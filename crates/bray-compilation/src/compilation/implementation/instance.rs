//! What a package states about an instance of an implementation, and what the types of a use already state.

use std::collections::BTreeSet;

use bray_binder::BindingQueryContext;
use bray_symbols::{
    ConstraintChoice, ConstraintReference, GenericOwnerId, ImplementationInstanceData, ImplementationInstanceId,
    ImplementationRequirementKey, ImplementationSymbolId, SatisfiedConstraint, SemanticReference, TypeData,
};

use super::{implementation_instance_requirement, own_implementation_instance};
use crate::compilation::Compilation;
use crate::compilation::binder::binding_query_error;
use crate::fact::{CancellationToken, FactQueryError};

impl Compilation {
    /// Returns the instance of an implementation that a package states for a constraint.
    pub(in crate::compilation) fn stated_implementation_instance(
        &self,
        implementation: ImplementationSymbolId,
        nested: &[SatisfiedConstraint],
        requirement: ImplementationRequirementKey,
        cancellation: &CancellationToken,
    ) -> Result<ImplementationInstanceId, FactQueryError> {
        let values = self.semantic_value_store()?;
        let context = self.binding_context(cancellation)?;
        let participating = self.implementation_headers_with(implementation, cancellation)?;

        let imported = match &participating {
            Some(_) => None,
            None => {
                let key = context
                    .symbol_key(implementation.into_any())
                    .map_err(binding_query_error)?
                    .expect("an imported implementation has a key");

                self.imported_implementation_header(&context, key, implementation)?
            }
        };

        let header = imported
            .as_ref()
            .or_else(|| participating.as_ref()?.value().header(implementation))
            .unwrap_or_else(|| panic!("a stated implementation has a header: {implementation:?}"));

        let substitution = self
            .match_implementation_header(header, requirement.subject(), requirement.trait_application(), cancellation)?
            .unwrap_or_else(|| {
                panic!("a stated implementation fits its constraint: {implementation:?}, {requirement:?}")
            });

        // The types of the requirement state the other choices. All of them are shared.
        let data = values.generic_substitution_data(substitution);
        let choices = data.choices().iter().chain(nested).cloned().collect::<Vec<_>>();

        let substitution = values
            .intern_generic_substitution(data.clone().with_choices(choices))
            .map_err(FactQueryError::SemanticValueStore)?;

        values
            .intern_implementation_instance(ImplementationInstanceData::new(implementation, substitution))
            .map_err(FactQueryError::SemanticValueStore)
    }

    /// Returns the constraints of an implementation that the types in its header have too. Matching the header with a use
    /// gives their choices, so a package doesn't state them again.
    pub(super) fn header_constraints(
        &self,
        implementation: ImplementationSymbolId,
        cancellation: &CancellationToken,
    ) -> Result<BTreeSet<ConstraintReference>, FactQueryError> {
        let values = self.semantic_value_store()?;
        let context = self.binding_context(cancellation)?;
        let owner = GenericOwnerId::try_new(implementation.into_any()).expect("an implementation can be generic");
        let identity = self.identity_of(owner, cancellation)?;
        let own = self.constraint_requirements(owner, identity, cancellation)?;
        let itself = own_implementation_instance(&context, implementation)?;
        let header = implementation_instance_requirement(&context, itself)?;

        let mut pending = vec![SemanticReference::ImplementationRequirement(header)];
        let mut visited = hashbrown::HashSet::new();
        let mut stated = BTreeSet::new();

        while let Some(reference) = pending.pop() {
            if !visited.insert(reference.clone()) {
                continue;
            }

            match reference {
                // What a type member stands for doesn't tell which type has it, and a value names no constraint.
                SemanticReference::Type(ty)
                    if matches!(values.type_data(ty), TypeData::TypeValuedMemberProjection { .. }) =>
                {
                    continue;
                }
                SemanticReference::ConstantTerm(_) => continue,
                SemanticReference::Substitution(substitution) => {
                    let data = values.generic_substitution_data(substitution);

                    // The header of an imported implementation already refers to the constraints.
                    stated.extend(data.choices().iter().filter_map(|choice| match choice.choice() {
                        ConstraintChoice::Constraint { constraint, .. } if constraint.declaration() == owner => {
                            Some(*constraint)
                        }
                        _ => None,
                    }));

                    for declaration in self.constrained_declarations(data.owner().symbol(), cancellation)? {
                        for requirement in
                            self.constraint_requirements(declaration, substitution, cancellation)?.value()
                        {
                            let required =
                                self.normal_requirement(requirement, declaration, substitution, cancellation)?;

                            stated.extend(
                                own.value()
                                    .iter()
                                    .find(|own| own.required == required)
                                    .map(|own| ConstraintReference::new(owner, own.position)),
                            );
                        }
                    }
                }
                _ => {}
            }

            values.written_references(reference, |reference| pending.push(reference));
        }

        Ok(stated)
    }
}
