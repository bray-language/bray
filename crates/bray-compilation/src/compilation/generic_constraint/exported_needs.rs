//! What a generic callable needs from its generic arguments, with the needs of everything that it calls and of the types
//! that it uses.
//!
//! A package records these needs in its interface, so the check of another package doesn't search the declarations behind
//! a call. Most callables only need a fixed size of some parameters.

use std::collections::{BTreeMap, BTreeSet};

use bray_symbols::{
    CallableDefinitionId, CallableInstanceData, GenericNeed, GenericSubstitutionId, NamedTypeSymbolId,
    SemanticReference, SemanticValueStore, TypeAssociatedLifecycleSlot, TypeId,
};
use hashbrown::{HashMap, HashSet};

use super::application::{applied_declaration, is_data_pointer, type_applications};
use super::generic_needs::WrittenNeeds;
use super::instantiation::storage_members;
use crate::compilation::Compilation;
use crate::compilation::checker::CompilationCheckerContext;
use crate::fact::{CancellationToken, FactQueryError, GenericUse};

impl Compilation {
    /// Returns what each of the given callables and everything behind it need from its generic arguments, in the order in
    /// which a search for a failure follows them. A callable that needs nothing is left out.
    pub(in crate::compilation) fn exported_generic_needs(
        &self,
        callables: impl IntoIterator<Item = CallableDefinitionId>,
        cancellation: &CancellationToken,
    ) -> Result<BTreeMap<CallableDefinitionId, Vec<GenericNeed>>, FactQueryError> {
        let values = self.semantic_value_store()?;
        let exported = callables.into_iter().collect::<BTreeSet<_>>();

        let mut written = HashMap::new();
        let mut pending = exported.iter().copied().collect::<Vec<_>>();

        while let Some(callable) = pending.pop() {
            if written.contains_key(&callable) {
                continue;
            }

            let needs = self.generic_needs(callable, cancellation)?;

            pending.extend(called_callables(values, &needs));
            written.insert(callable, needs);
        }

        let components = bray_base::strongly_connected_components(exported.iter().copied(), |callable| {
            called_callables(values, &written[&callable]).collect::<Vec<_>>()
        });

        let mut finished = HashMap::new();

        // A component comes before those that it calls, and every member but the first calls an earlier one. So only the
        // first callable of a circle follows the whole circle.
        for callable in components.into_iter().rev().flatten() {
            let mut collector = NeedCollector {
                compilation: self,
                checker: self.checker_context(cancellation)?,
                cancellation,
                values,
                finished: &finished,
                found: Vec::new(),
                known: HashSet::new(),
                reached: HashSet::new(),
                applied: Vec::new(),
            };

            for (need, _) in written[&callable].iter() {
                // The cached needs of the callable are shared.
                collector.add(need.clone())?;
            }

            let needs = collector.found;

            finished.insert(callable, needs);
        }

        Ok(finished
            .into_iter()
            .filter(|(callable, needs)| !needs.is_empty() && exported.contains(callable))
            .collect())
    }
}

/// Returns the callables whose needs the given needs include.
fn called_callables(values: &SemanticValueStore, needs: &WrittenNeeds) -> impl Iterator<Item = CallableDefinitionId> {
    needs.iter().filter_map(|(need, _)| match need {
        GenericNeed::Call { callable, dispatch: None } => Some(values.callable_instance_data(*callable).definition()),
        _ => None,
    })
}

struct NeedCollector<'compilation> {
    compilation: &'compilation Compilation,
    checker: CompilationCheckerContext<'compilation>,
    cancellation: &'compilation CancellationToken,
    values: &'compilation SemanticValueStore,
    /// What the callables that are done need, with everything behind them.
    finished: &'compilation HashMap<CallableDefinitionId, Vec<GenericNeed>>,
    found: Vec<GenericNeed>,
    known: HashSet<GenericNeed>,
    /// The uses whose needs are found or are being looked for.
    reached: HashSet<GenericUse>,
    /// The arguments that lead to the current use. A declaration can use itself with ever larger arguments.
    applied: Vec<GenericSubstitutionId>,
}

impl NeedCollector<'_> {
    /// Adds a need, or what it comes down to when that is the same for all arguments.
    fn add(&mut self, need: GenericNeed) -> Result<(), FactQueryError> {
        match need {
            GenericNeed::FixedSize(ty) if self.values.always_has_value(SemanticReference::Type(ty)) => {
                // Arguments can also give a type its value, which then fails for all arguments of the callable.
                if bray_checker::stored_type_problem(&self.checker, ty)?.is_some() {
                    self.keep(need);
                }

                for parameter in bray_checker::stored_type_parameters(self.values, ty) {
                    self.keep(GenericNeed::FixedSize(parameter));
                }

                self.add_types(ty)
            }
            GenericNeed::Type(ty) if self.values.always_has_value(SemanticReference::Type(ty)) => self.add_types(ty),
            GenericNeed::Call { callable, dispatch: None } => {
                let callable = *self.values.callable_instance_data(callable);

                if self
                    .values
                    .always_has_value(SemanticReference::Substitution(callable.substitution()))
                {
                    self.add_call(callable)
                } else {
                    self.keep(need);

                    Ok(())
                }
            }
            // What a call through a constraint runs depends on the arguments, and so does whether a constant has a value.
            _ => {
                self.keep(need);

                Ok(())
            }
        }
    }

    fn keep(&mut self, need: GenericNeed) {
        if self.known.insert(need.clone()) {
            self.found.push(need);
        }
    }

    /// Adds the needs of the declarations that a type applies.
    fn add_types(&mut self, ty: TypeId) -> Result<(), FactQueryError> {
        for application in type_applications(self.values, ty) {
            let (declaration, substitution) =
                applied_declaration(self.values, application).expect("the type applies a declaration");

            if let Some(definition) = NamedTypeSymbolId::try_from_any(declaration) {
                self.follow(GenericUse::Type(application), substitution, |needs| {
                    needs.add_declared_type(definition, application, substitution)
                })?;
            }
        }

        Ok(())
    }

    /// Adds the needs of the fields of a type and of what runs at the end of its values.
    fn add_declared_type(
        &mut self,
        definition: NamedTypeSymbolId,
        ty: TypeId,
        substitution: GenericSubstitutionId,
    ) -> Result<(), FactQueryError> {
        // What a pointer needs from its element is not a fixed size.
        if is_data_pointer(&self.checker, ty) {
            self.keep(GenericNeed::Type(ty));

            return Ok(());
        }

        let representation = self
            .compilation
            .declared_type_representation_with_cancellation(definition, self.cancellation)?;

        for (_, template) in storage_members(representation.value().storage()) {
            if let Some(field) = self.compilation.resolve_declared_type(template, self.cancellation)?
                && !self.values.type_is_concrete(field)
            {
                self.add_given(&GenericNeed::FixedSize(field), substitution)?;
            }
        }

        for slot in [
            TypeAssociatedLifecycleSlot::Finalizer,
            TypeAssociatedLifecycleSlot::Destructor,
        ] {
            let selected = self.compilation.selected_lifecycle_callable(ty, slot, self.cancellation)?;

            if let Some(callable) = *selected.value() {
                self.add_call(callable)?;
            }
        }

        Ok(())
    }

    /// Adds the needs of a callable for the arguments that a call gives it.
    fn add_call(&mut self, callable: CallableInstanceData) -> Result<(), FactQueryError> {
        let substitution = callable.substitution();

        // A declaration without parameters is checked on its own.
        if self.values.generic_substitution_data(substitution).bindings().is_empty() {
            return Ok(());
        }

        self.follow(GenericUse::Callable(callable, None), substitution, |needs| {
            if let Some(finished) = needs.finished.get(&callable.definition()) {
                return finished.iter().try_for_each(|need| needs.add_given(need, substitution));
            }

            let called = needs.compilation.generic_needs(callable.definition(), needs.cancellation)?;

            for (need, _) in called.iter() {
                needs.add_given(need, substitution)?;
            }

            Ok(())
        })
    }

    /// Adds a need of a generic declaration for the arguments of one use.
    fn add_given(&mut self, need: &GenericNeed, substitution: GenericSubstitutionId) -> Result<(), FactQueryError> {
        let need = self
            .values
            .substitute_value(need, substitution)
            .map_err(FactQueryError::SemanticValueStore)?;

        self.add(need)
    }

    /// Adds the needs of one use, unless they are known or its arguments only grow from the ones that lead to it.
    fn follow(
        &mut self,
        used: GenericUse,
        substitution: GenericSubstitutionId,
        add_needs: impl FnOnce(&mut Self) -> Result<(), FactQueryError>,
    ) -> Result<(), FactQueryError> {
        self.cancellation.check()?;

        if self.reached.contains(&used) || self.compilation.grows_from_any(substitution, &self.applied)? {
            return Ok(());
        }

        self.reached.insert(used);
        self.applied.push(substitution);

        add_needs(self)?;

        self.applied.pop();

        Ok(())
    }
}
