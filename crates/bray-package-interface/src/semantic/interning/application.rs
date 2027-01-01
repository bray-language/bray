use std::collections::BTreeSet;

use bray_symbols::{
    ConstraintChoice, GenericSubstitutionData, ImplementationSymbolId, SatisfiedConstraint, SemanticValueStore,
};

use crate::InterfaceSemantics;

use super::{InterfaceSemanticInternError, InterfaceSymbolResolver, InternState};

impl InternState<'_> {
    pub(super) fn intern_substitutions(
        &mut self,
        semantics: &InterfaceSemantics,
        store: &SemanticValueStore,
        symbols: &impl InterfaceSymbolResolver,
        participating: &BTreeSet<ImplementationSymbolId>,
    ) -> Result<(), InterfaceSemanticInternError> {
        for (index, input) in semantics.substitutions.iter().enumerate() {
            if self.substitutions.values()[index].is_some() {
                continue;
            }

            if let Some(data) = self.convert_value(input, symbols)? {
                let data = data.checked().map_err(InterfaceSemanticInternError::InvalidSubstitution)?;
                let data = without_own_choices(data, participating);

                self.substitutions.values_mut()[index] = Some(store.intern_generic_substitution(data)?);
            }
        }

        Ok(())
    }

    pub(super) fn intern_trait_applications(
        &mut self,
        semantics: &InterfaceSemantics,
        store: &SemanticValueStore,
        symbols: &impl InterfaceSymbolResolver,
    ) -> Result<(), InterfaceSemanticInternError> {
        for (index, input) in semantics.trait_applications.iter().enumerate() {
            if self.trait_applications.values()[index].is_some() {
                continue;
            }

            if let Some(data) = self.convert_value(input, symbols)? {
                self.trait_applications.values_mut()[index] = Some(store.intern_trait_application(data)?);
            }
        }

        Ok(())
    }

    pub(super) fn intern_callable_instances(
        &mut self,
        semantics: &InterfaceSemantics,
        store: &SemanticValueStore,
        symbols: &impl InterfaceSymbolResolver,
    ) -> Result<(), InterfaceSemanticInternError> {
        for (index, input) in semantics.callable_instances.iter().enumerate() {
            if self.callable_instances.values()[index].is_some() {
                continue;
            }

            if let Some(data) = self.convert_value(input, symbols)? {
                self.callable_instances.values_mut()[index] = Some(store.intern_callable_instance(data)?);
            }
        }

        Ok(())
    }

    pub(super) fn intern_implementation_instances(
        &mut self,
        semantics: &InterfaceSemantics,
        store: &SemanticValueStore,
        symbols: &impl InterfaceSymbolResolver,
    ) -> Result<(), InterfaceSemanticInternError> {
        for (index, input) in semantics.implementation_instances.iter().enumerate() {
            if self.implementation_instances.values()[index].is_some() {
                continue;
            }

            if let Some(data) = self.convert_value(input, symbols)? {
                self.implementation_instances.values_mut()[index] = Some(store.intern_implementation_instance(data)?);
            }
        }

        Ok(())
    }
}

/// Removes the choices that the reading package would make for the same constraints.
fn without_own_choices(
    data: GenericSubstitutionData,
    participating: &BTreeSet<ImplementationSymbolId>,
) -> GenericSubstitutionData {
    if data.choices().is_empty() {
        return data;
    }

    let choices = other_choices(data.choices(), participating);

    data.with_choices(choices)
}

fn other_choices(
    choices: &[SatisfiedConstraint],
    participating: &BTreeSet<ImplementationSymbolId>,
) -> Vec<SatisfiedConstraint> {
    choices
        .iter()
        .filter_map(|satisfied| {
            let choice = match satisfied.choice() {
                ConstraintChoice::Implementation { implementation, nested, .. } => {
                    let nested = other_choices(nested, participating);

                    let is_own = participating.contains(implementation);

                    if is_own && nested.is_empty() {
                        return None;
                    }

                    ConstraintChoice::Implementation {
                        implementation: *implementation,
                        nested: nested.into(),
                        is_own,
                    }
                }
                choice @ ConstraintChoice::Constraint { .. } => choice.clone(),
            };

            Some(SatisfiedConstraint::new(*satisfied.constraint(), choice))
        })
        .collect()
}
