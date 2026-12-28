//! Which code can only move the values with borrows that it gets, each as a whole, because it knows nothing about their
//! types.

use hashbrown::HashSet;

use bray_binder::{BindingQueryContext, SymbolQueryProvider};
use bray_checker::TypeNormalizer;
use bray_ir::MirUnit;
use bray_symbols::{
    AnySymbolId, CallableInstanceData, CallableSymbolId, CheckedConstraintKind, GenericArgument, GenericOwnerId,
    GenericSubstitutionId, GenericTypeConstraintsQuery, ImplementationCoherenceQuery, ImplementationInstanceId,
    ImplementationRequirementKey, SemanticReference, SymbolQueryRequest,
};

use super::super::borrows::TypeContents;
use super::super::callees::declared_instance;
use super::stored::InputReach;
use crate::compilation::Compilation;
use crate::compilation::binder::{ClauseInputs, binding_query_error};
use crate::fact::{CancellationToken, FactQueryError};

impl Compilation {
    /// Returns for each input of a declaration whether its body can only move or end the values with the borrows that are
    /// already inside the input, each as a whole. The answer is empty when that is so for no input.
    ///
    /// It can where the type of the input shows no borrow, so that they all lie within values of type parameters, and where
    /// no input brings code along that knows those types. The traits that a declaration requires can give a call such code
    /// too, which [`Self::dividing_callees`] finds.
    pub(super) fn moves_whole(
        &self,
        callable: CallableSymbolId,
        inputs: &ClauseInputs,
        cancellation: &CancellationToken,
    ) -> Result<Box<[bool]>, FactQueryError> {
        let values = self.semantic_value_store()?;
        let reach = self.input_reach(inputs, cancellation)?;
        let brought = || reach.iter().map(InputReach::brought_type);

        // The members of a trait are implemented by code that can know the type.
        if brought().flatten().all(|ty| values.type_is_concrete(ty))
            || matches!(callable.into_any(), AnySymbolId::TraitCallableMember(_))
        {
            return Ok(Box::default());
        }

        let mut outside = TypeContents::outside_code();

        for ty in brought() {
            if ty.map_or(Ok(true), |ty| self.may_contain(ty, &mut outside))? {
                return Ok(Box::default());
            }
        }

        let mut shown = TypeContents::reference_places();

        // Every input has a known type here.
        brought().flatten().map(|ty| Ok(!self.may_contain(ty, &mut shown)?)).collect()
    }

    /// Returns the declarations with generic arguments that a body calls and that can take values with borrows apart,
    /// although their types hide the borrows. A trait or another type that they require of a type parameter lets them.
    pub(in crate::compilation::lowering) fn dividing_callees(
        &self,
        mir: &MirUnit,
        cancellation: &CancellationToken,
    ) -> Result<HashSet<CallableInstanceData>, FactQueryError> {
        let context = self.binding_context(cancellation)?;
        let mut search = DivisionSearch::default();
        let mut asked = HashSet::new();
        let mut dividing = HashSet::new();

        for instance in mir
            .operations()
            .iter()
            .filter_map(|operation| declared_instance(operation.kind()))
        {
            if !asked.insert(instance) {
                continue;
            }

            search.visited.clear();

            let mut next = Some(instance.definition().callable_symbol().into_any());

            // The declarations around the callable have constraints too.
            while let Some(symbol) = next {
                if let Some(owner) = GenericOwnerId::try_new(symbol)
                    && self.can_divide(owner, instance.substitution(), &mut search, cancellation)?
                {
                    dividing.insert(instance);

                    break;
                }

                next = context.containing_symbol(symbol).map_err(binding_query_error)?;
            }
        }

        Ok(dividing)
    }

    /// Returns whether the constraints of a declaration let it take values with borrows apart when it has some generic
    /// arguments. A type condition such as `disposable<T>()` takes no value apart.
    fn can_divide(
        &self,
        owner: GenericOwnerId,
        substitution: GenericSubstitutionId,
        search: &mut DivisionSearch,
        cancellation: &CancellationToken,
    ) -> Result<bool, FactQueryError> {
        let values = self.semantic_value_store()?;
        let mut borrowing = Vec::new();

        for binding in values.generic_substitution_data(substitution).bindings() {
            if let GenericArgument::Type(ty) = binding.argument()
                && self.may_contain(ty, &mut search.borrows)?
            {
                borrowing.push(binding.parameter());
            }
        }

        if borrowing.is_empty() {
            return Ok(false);
        }

        let is_about_borrows = |required: [SemanticReference; 2]| {
            values
                .named_parameters(required)
                .iter()
                .any(|parameter| borrowing.contains(parameter))
        };

        let constraints = self
            .binding_context(cancellation)?
            .resolve_symbol_query(SymbolQueryRequest::<GenericTypeConstraintsQuery>::new(owner))
            .map_err(binding_query_error)?;

        for constraint in constraints.value().constraints() {
            let CheckedConstraintKind::TypeEquality { left, right } = constraint.kind() else {
                continue;
            };

            if is_about_borrows([
                SemanticReference::Type(left),
                SemanticReference::Type(right),
            ]) && (self.may_contain(left, &mut search.shown)? || self.may_contain(right, &mut search.shown)?)
            {
                return Ok(true);
            }
        }

        let checker = self.checker_context(cancellation)?;
        let mut normalizer = TypeNormalizer::new(&checker, None);

        for requirement in self.constraint_requirements(owner, substitution, cancellation)?.value() {
            let constraint = requirement.constraint;

            if is_about_borrows([
                SemanticReference::Type(constraint.subject()),
                SemanticReference::TraitApplication(constraint.trait_application()),
            ]) {
                let required = ImplementationRequirementKey::new(
                    normalizer.normalize_type(requirement.required.subject())?,
                    normalizer.normalize_trait_application(requirement.required.trait_application())?,
                );

                // Nothing is known about the code behind a constraint of the body itself.
                let Some(witness) = self.selected_implementation(required, &[], cancellation)? else {
                    return Ok(true);
                };

                if self.implementation_can_divide(witness, search, cancellation)? {
                    return Ok(true);
                }
            }
        }

        Ok(false)
    }

    /// Returns whether an implementation can take the values with borrows apart that its types contain.
    fn implementation_can_divide(
        &self,
        witness: ImplementationInstanceId,
        search: &mut DivisionSearch,
        cancellation: &CancellationToken,
    ) -> Result<bool, FactQueryError> {
        // An implementation that needs itself again adds nothing.
        if !search.visited.insert(witness) {
            return Ok(false);
        }

        let values = self.semantic_value_store()?;
        let instance = values.implementation_instance_data(witness);

        let header = self
            .binding_context(cancellation)?
            .resolve_symbol_query(SymbolQueryRequest::<ImplementationCoherenceQuery>::new(instance.definition()))
            .map_err(binding_query_error)?;

        let subject = header.value().subject();

        let owner = GenericOwnerId::try_new(instance.definition().into_any())
            .expect("an implementation can have generic parameters");

        Ok(self.may_contain(subject, &mut search.shown)?
            || self.may_contain(subject, &mut search.outside)?
            || self.can_divide(owner, instance.substitution(), search, cancellation)?)
    }
}

/// What a search for code that takes values apart found out so far.
struct DivisionSearch {
    /// Which types can contain a borrow.
    borrows: TypeContents,
    /// Which types show a place for a borrow.
    shown: TypeContents,
    /// Which types can bring code along that knows the types of the values.
    outside: TypeContents,
    /// The implementations that the search for one callee looked at.
    visited: HashSet<ImplementationInstanceId>,
}

impl Default for DivisionSearch {
    fn default() -> Self {
        Self {
            borrows: TypeContents::borrows(),
            shown: TypeContents::reference_places(),
            outside: TypeContents::outside_code(),
            visited: HashSet::new(),
        }
    }
}
