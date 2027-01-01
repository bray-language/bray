//! What decides whether a type gets a trait from its parts.

use std::sync::Arc;

use bray_diagnostics::DiagnosticBag;
use bray_symbols::{
    AnySymbolId, CheckedConstraintKind, GenericOwnerId, GenericSubstitutionId, ImplementationSelection,
    ImplementationSymbolId, NamedTypeSymbolId, SemanticReference, TraitSymbolId, TypeData, TypeId, TypeWalk,
};

use crate::compilation::Compilation;
use crate::compilation::implementation::parts::model::PartsImplementation;
use crate::compilation::implementation::parts::substitutions::ConstraintSubstitutions;
use crate::compilation::substitution::open_named_type;
use crate::compilation::type_cycles::TELLING_VERSIONS;
use crate::fact::{CancellationToken, CompilationFactKey, FactQueryError};

impl Compilation {
    /// Returns the arguments under which the constraints of `owner` have to hold.
    ///
    /// The constraint on a part, such as `P: Equatable<P>`, means for the type `(u32, string)` that each element implements
    /// `Equatable` of itself, so the substitution for one element binds the parameter for a part to that element. A struct
    /// or a union needs the same of the types that its own arguments decide. Its other parts were checked where it is
    /// declared. While the argument isn't known yet, there are no parts to tell apart, and `substitution` stands for
    /// itself.
    pub(in crate::compilation) fn constraint_substitutions(
        &self,
        owner: AnySymbolId,
        substitution: GenericSubstitutionId,
        cancellation: &CancellationToken,
    ) -> Result<ConstraintSubstitutions, FactQueryError> {
        let Some(parts) = self.parts_of_owner(owner, cancellation)? else {
            return Ok(ConstraintSubstitutions::shared(substitution));
        };

        let each = self.substitutions_of_parts(parts, substitution, cancellation, |definition, named| {
            Ok(self.parts_conditions(definition, named, cancellation)?.to_vec())
        })?;

        let values = self.semantic_value_store()?;
        let part = parts.has_own_part().then(|| parts.part_type(values));

        Ok(match each {
            Some(each) => ConstraintSubstitutions::for_parts(substitution, part, each),
            None => ConstraintSubstitutions::shared(substitution),
        })
    }

    /// Returns the substitutions under which a static guard of `owner` has to hold: one for each part in a built-in
    /// implementation for types that get its trait from their parts, and `substitution` itself otherwise. No guard in
    /// source can name a part.
    pub(in crate::compilation) fn guard_substitutions(
        &self,
        owner: AnySymbolId,
        substitution: GenericSubstitutionId,
        cancellation: &CancellationToken,
    ) -> Result<Vec<GenericSubstitutionId>, FactQueryError> {
        let parts = self.parts_of_owner(owner, cancellation)?;

        let Some(parts) = parts.filter(|parts| !parts.has_own_part()) else {
            return Ok(vec![substitution]);
        };

        let each = self.substitutions_of_parts(parts, substitution, cancellation, |definition, _| {
            let open = self.open_arguments(definition, cancellation)?;
            let fields = self.type_fields(definition, open, cancellation)?;

            Ok(fields.iter().flat_map(|fields| fields.iter()).map(|field| field.ty).collect())
        })?;

        Ok(each.unwrap_or_else(|| vec![substitution]))
    }

    fn parts_of_owner(
        &self,
        owner: AnySymbolId,
        cancellation: &CancellationToken,
    ) -> Result<Option<PartsImplementation>, FactQueryError> {
        match ImplementationSymbolId::try_from_any(owner) {
            Some(implementation) => self.as_parts_implementation(implementation, cancellation),
            None => Ok(None),
        }
    }

    /// Returns the arguments of an implementation for each part, or nothing when `substitution` tells no parts apart.
    /// `types_of` tells which types stand for a struct or a union, in terms of its own parameters.
    fn substitutions_of_parts(
        &self,
        parts: PartsImplementation,
        substitution: GenericSubstitutionId,
        cancellation: &CancellationToken,
        types_of: impl FnOnce(NamedTypeSymbolId, TraitSymbolId) -> Result<Vec<TypeId>, FactQueryError>,
    ) -> Result<Option<Vec<GenericSubstitutionId>>, FactQueryError> {
        let values = self.semantic_value_store()?;

        // These are the arguments for one part already.
        if parts.names_part(values, substitution) {
            return Ok(None);
        }

        let whole = parts.whole_type(values, substitution);

        let types = match values.type_data(whole) {
            TypeData::Tuple(elements) => elements.to_vec(),
            TypeData::Named { definition, substitution: arguments } => {
                let named = parts.named(values);

                // The substitution is the one for a part already, and the part has its own implementation or none.
                if !self.names_for_parts(whole, named, cancellation)? {
                    return Ok(None);
                }

                types_of(*definition, named)?
                    .into_iter()
                    .map(|ty| values.substitute_type(ty, *arguments))
                    .collect::<Result<_, _>>()?
            }
            _ => return Ok(None),
        };

        types
            .into_iter()
            .map(|ty| {
                parts
                    .with_part(values, substitution, ty)
                    .map_err(FactQueryError::SemanticValueStore)
            })
            .collect::<Result<_, _>>()
            .map(Some)
    }

    /// Returns the types that have to implement a trait so that a type gets it from its parts, where that depends on the
    /// parameters of the type. A type that its declaration already requires to implement the trait isn't one of them.
    pub(in crate::compilation) fn parts_conditions(
        &self,
        subject: NamedTypeSymbolId,
        definition: TraitSymbolId,
        cancellation: &CancellationToken,
    ) -> Result<Arc<[TypeId]>, FactQueryError> {
        let cell = self.state.parts_conditions.cell((subject, definition));

        cell.get_or_compute(
            &self.state.fact_runtime,
            CompilationFactKey::PartsConditions(subject, definition),
            cancellation,
            || {
                if self.is_imported_type(subject)? {
                    let representation = self.declared_type_representation_with_cancellation(subject, cancellation)?;

                    return Ok(representation
                        .value()
                        .parts_implementations()
                        .iter()
                        .find(|implementation| implementation.definition() == definition)
                        .map_or_else(Arc::default, |implementation| implementation.conditions().into()));
                }

                self.compute_parts_conditions(subject, definition, cancellation).map(Arc::from)
            },
        )
        .cloned()
    }

    /// Follows the implementations that the parts need down to the types that only the arguments of `subject` decide.
    /// The type itself can be among its own parts, as in a list of nodes in a node, and then needs nothing more.
    fn compute_parts_conditions(
        &self,
        subject: NamedTypeSymbolId,
        definition: TraitSymbolId,
        cancellation: &CancellationToken,
    ) -> Result<Vec<TypeId>, FactQueryError> {
        let Some(parts) = self.parts_implementation(definition, cancellation)? else {
            return Ok(Vec::new());
        };

        let values = self.semantic_value_store()?;
        let declared = self.constraints_for_parts(subject, parts, cancellation)?;
        let open = open_named_type(&self.binding_context(cancellation)?, subject)?;

        let mut walk = TypeWalk::new(values, [open]);
        let mut conditions = Vec::new();

        while let Some(ty) = walk.next_type() {
            cancellation.check()?;

            // What a type without open parameters needs is checked where the type is declared.
            if !values.is_generic(SemanticReference::Type(ty))
                || walk.repeats(TELLING_VERSIONS)
                || declared.contains(&parts.satisfactions(values, ty)?[0])
            {
                continue;
            }

            match self.needed_parts(parts, definition, ty, &declared, cancellation)? {
                Some(needed) => walk.add_parts(needed),
                None => conditions.push(ty),
            }
        }

        Ok(conditions)
    }

    /// Returns the types that have to implement the trait so that `ty` does, or nothing when more than that decides it.
    fn needed_parts(
        &self,
        parts: PartsImplementation,
        definition: TraitSymbolId,
        ty: TypeId,
        declared: &[CheckedConstraintKind],
        cancellation: &CancellationToken,
    ) -> Result<Option<Vec<TypeId>>, FactQueryError> {
        let values = self.semantic_value_store()?;

        if let TypeData::Named { definition: named, substitution } = values.type_data(ty)
            && self.names_for_parts(ty, definition, cancellation)?
        {
            let fields = self.type_fields(*named, *substitution, cancellation)?;

            return Ok(Some(
                fields.iter().flat_map(|fields| fields.iter()).map(|field| field.ty).collect(),
            ));
        }

        if matches!(
            values.type_data(ty),
            TypeData::TypeParameter(_) | TypeData::ContextualSelf(_) | TypeData::TypeValuedMemberProjection { .. }
        ) {
            return Ok(None);
        }

        let Some(candidate) = self.fitting_candidate(parts.requirement(values, ty)?, cancellation)? else {
            return Ok(None);
        };

        let owner = values.generic_substitution_data(candidate.substitution()).owner();

        let mut needed = Vec::new();
        let mut known = declared.to_vec();

        for required in self
            .constraint_requirements(owner, candidate.substitution(), cancellation)?
            .value()
            .iter()
            .map(|requirement| requirement.required)
        {
            // Other implementations ask for the refined trait and promise more when their parts meet the refinement.
            let is_shared = required == parts.part_requirement(values, required.subject())?
                || required == parts.requirement(values, required.subject())?;

            if is_shared {
                needed.push(required.subject());
                known.extend(parts.satisfactions(values, required.subject())?);
            }
        }

        // The implementation can also have constraints of other kinds.
        let (meets, _) = self.part_meets(parts, ty, &known, cancellation)?;

        Ok(meets.then_some(needed))
    }

    /// Whether the type of a part has what the parts need, where `known` holds. Also returns the diagnostics of the search
    /// for its implementation.
    pub(super) fn part_meets(
        &self,
        parts: PartsImplementation,
        ty: TypeId,
        known: &[CheckedConstraintKind],
        cancellation: &CancellationToken,
    ) -> Result<(bool, DiagnosticBag), FactQueryError> {
        let values = self.semantic_value_store()?;
        let implemented = parts.requirement(values, ty)?;
        let needed = parts.part_requirement(values, ty)?;
        let selection = self.implementation_selection_with_constraint_evidence(implemented, known, cancellation)?;

        let meets = match selection.value() {
            ImplementationSelection::Selected(_) if implemented == needed => true,
            ImplementationSelection::Selected(implementation) => {
                // Nothing declared adds anything to what closed types say themselves.
                let known = if self.requirement_is_concrete(needed)? {
                    &[]
                } else {
                    known
                };

                self.implementation_meets_refinement(
                    (ty, needed.trait_application()),
                    *implementation,
                    known,
                    cancellation,
                )?
            }
            _ => false,
        };

        Ok((meets, selection.diagnostics().clone()))
    }

    /// Returns what the declaration of a type says about its parameters, and what the implementation that the type gets from
    /// its parts says about its own. What that one says about the parts has to be found out.
    pub(super) fn constraints_for_parts(
        &self,
        subject: NamedTypeSymbolId,
        parts: PartsImplementation,
        cancellation: &CancellationToken,
    ) -> Result<Vec<CheckedConstraintKind>, FactQueryError> {
        let owner =
            |symbol| GenericOwnerId::try_new(symbol).expect("a named type and an implementation can be generic");

        let owners = [subject.into_any(), parts.symbol.into_any()].map(|symbol| owner(symbol).into());

        let mut constraints = self.declared_constraints(owners, cancellation)?;
        let values = self.semantic_value_store()?;

        constraints.retain(|constraint| !parts.constrains_part(values, constraint));

        Ok(constraints)
    }

    /// Returns the parameters of a type as its own arguments.
    pub(super) fn open_arguments(
        &self,
        subject: NamedTypeSymbolId,
        cancellation: &CancellationToken,
    ) -> Result<GenericSubstitutionId, FactQueryError> {
        let open = open_named_type(&self.binding_context(cancellation)?, subject)?;

        let TypeData::Named { substitution, .. } = self.semantic_value_store()?.type_data(open) else {
            panic!("the type of {subject:?} is a named type");
        };

        Ok(*substitution)
    }
}
