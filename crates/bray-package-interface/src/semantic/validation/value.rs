use bray_symbols::{SemanticReference, SemanticValue};

use crate::{InterfaceIds, InterfaceSemantics, InterfaceTypeId, InterfaceValidationError, PackageInterfaceSurface};

use bray_diagnostics::DiagnosticInterfaceSemanticRule as Rule;

use super::lookup::{declaration_subject, slot};
use super::surface::validate_symbol;
use crate::InterfaceValidationField as Field;
use crate::semantic::codec::broken_rule;
use crate::semantic::model::{InterfaceType, ValueTable};

impl InterfaceSemantics {
    pub(super) fn validate_value_graph(
        &self,
        symbol_count: usize,
        dependency_count: usize,
    ) -> Result<(), InterfaceValidationError> {
        self.validate_all_references(self.substitutions.values(), symbol_count, dependency_count)?;
        self.validate_all_references(self.trait_applications.values(), symbol_count, dependency_count)?;
        self.validate_all_references(self.callable_instances.values(), symbol_count, dependency_count)?;
        self.validate_all_references(self.implementation_instances.values(), symbol_count, dependency_count)?;
        self.validate_all_references(self.types.values(), symbol_count, dependency_count)?;

        for ty in &self.types {
            if let InterfaceType::Callable(callable) = ty {
                self.validate_phase_behaviors(callable.phase_behaviors())?;
            }
        }

        validate_type_depth(self)?;

        self.validate_all_references(self.constant_values.values(), symbol_count, dependency_count)?;
        self.validate_all_references(self.constant_terms.values(), symbol_count, dependency_count)?;

        Ok(())
    }

    /// Checks that every ID in a semantic value names a record or symbol of this interface.
    pub(in crate::semantic::validation) fn validate_references<T: SemanticValue<InterfaceIds>>(
        &self,
        value: &T,
        symbol_count: usize,
        dependency_count: usize,
    ) -> Result<(), InterfaceValidationError> {
        let mut result = Ok(());

        value.references(|reference| {
            if result.is_ok() {
                result = self.validate_reference(reference, symbol_count, dependency_count);
            }
        });

        result
    }

    fn validate_reference(
        &self,
        reference: SemanticReference<InterfaceIds>,
        symbol_count: usize,
        dependency_count: usize,
    ) -> Result<(), InterfaceValidationError> {
        match reference {
            SemanticReference::Type(id) => slot(&self.types, id.raw(), Field::Type).map(drop),
            SemanticReference::ConstantValue(id) => {
                slot(&self.constant_values, id.raw(), Field::ConstantValue).map(drop)
            }
            SemanticReference::ConstantTerm(id) => {
                slot(&self.constant_terms, id.raw(), Field::ConstantTerm).map(drop)
            }
            SemanticReference::Substitution(id) => {
                slot(&self.substitutions, id.raw(), Field::Substitution).map(drop)
            }
            SemanticReference::TraitApplication(id) => {
                slot(&self.trait_applications, id.raw(), Field::TraitApplication).map(drop)
            }
            SemanticReference::CallableInstance(id) => {
                slot(&self.callable_instances, id.raw(), Field::CallableInstance).map(drop)
            }
            SemanticReference::ImplementationInstance(id) => {
                slot(&self.implementation_instances, id.raw(), Field::ImplementationInstance).map(drop)
            }
            SemanticReference::ImplementationRequirement((subject, application)) => {
                slot(&self.types, subject.raw(), Field::Type)?;

                slot(&self.trait_applications, application.raw(), Field::TraitApplication).map(drop)
            }
            SemanticReference::StaticReference(id) => self.validate_references(&id, symbol_count, dependency_count),
            SemanticReference::Symbol(id) => validate_symbol(&id, symbol_count, dependency_count),
        }
    }

    pub(in crate::semantic::validation) fn validate_all_references<T: SemanticValue<InterfaceIds>>(
        &self,
        values: &[T],
        symbol_count: usize,
        dependency_count: usize,
    ) -> Result<(), InterfaceValidationError> {
        values
            .iter()
            .try_for_each(|value| self.validate_references(value, symbol_count, dependency_count))
    }

    /// Checks that a callable instance names a callable definition with its own substitution.
    pub(in crate::semantic::validation) fn validate_callable_instance(
        &self,
        instance: crate::InterfaceCallableInstanceId,
        surface: &PackageInterfaceSurface,
    ) -> Result<(), InterfaceValidationError> {
        let instance = self.callable_instance_at(instance)?;

        let substitution = self.substitution_at(instance.substitution())?;

        if !super::surface::validate_symbol_kind(&instance.definition(), surface)?.is_callable() {
            return Err(broken_rule(
                Rule::CallTargetNotCallable,
                declaration_subject(&instance.definition()),
            ));
        }

        if substitution.owner() != instance.definition() {
            return Err(broken_rule(
                Rule::SubstitutionOwner,
                declaration_subject(&instance.definition()),
            ));
        }

        Ok(())
    }
}

fn validate_type_depth(semantics: &InterfaceSemantics) -> Result<(), InterfaceValidationError> {
    let field = crate::InterfaceValidationField::Type;

    let depth = interface_type_graph_depth(&semantics.types).map_err(|error| match error {
        InterfaceTypeGraphError::MissingReference(index) => {
            crate::semantic::codec::malformed(crate::InterfaceMalformedCause::InvalidReference {
                field,
                index: u64::from(index),
                available: semantics.types.len() as u64,
            })
        }
        InterfaceTypeGraphError::Cycle(id) => {
            crate::semantic::codec::malformed(crate::InterfaceMalformedCause::Cycle { field, index: u64::from(id) })
        }
    })?;

    check_depth(depth)
}

/// How deep semantic values may lie in each other. The compiler visits them with recursive functions, so without a bound
/// a value that is nested deeply enough would overflow the stack. Written types can't be nested more than half as deep.
const MAXIMUM_DEPTH: u64 = 256;

/// Rejects a value that lies in too many others.
pub(in crate::semantic) fn check_depth(depth: u64) -> Result<(), InterfaceValidationError> {
    if depth > MAXIMUM_DEPTH {
        return Err(InterfaceValidationError::SemanticValueTooDeep { depth, maximum: MAXIMUM_DEPTH });
    }

    Ok(())
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::semantic) enum InterfaceTypeGraphError {
    MissingReference(u32),
    /// The type with this ID reaches itself.
    Cycle(u32),
}

pub(in crate::semantic) fn interface_type_graph_depth(
    types: &ValueTable<InterfaceType>,
) -> Result<u64, InterfaceTypeGraphError> {
    #[derive(Clone, Copy)]
    enum VisitState {
        Unvisited,
        Visiting,
        Complete(u64),
    }

    let position = |id| types.position(id).ok_or(InterfaceTypeGraphError::MissingReference(id));

    let mut states = vec![VisitState::Unvisited; types.len()];
    let mut maximum = 0_u64;

    let mut pending = Vec::new();

    for root in types.ids() {
        pending.push((root, false));

        while let Some((id, exiting)) = pending.pop() {
            let index = position(id)?;
            let ty = &types.values()[index];

            if exiting {
                let mut depth = 1_u64;

                for child in direct_type_children(ty) {
                    let VisitState::Complete(child_depth) = states[position(child.raw())?] else {
                        return Err(InterfaceTypeGraphError::Cycle(child.raw()));
                    };

                    depth = depth.max(child_depth.saturating_add(1));
                }

                states[index] = VisitState::Complete(depth);
                maximum = maximum.max(depth);

                continue;
            }

            match states[index] {
                VisitState::Complete(_) => continue,
                VisitState::Visiting => return Err(InterfaceTypeGraphError::Cycle(id)),
                VisitState::Unvisited => states[index] = VisitState::Visiting,
            }

            pending.push((id, true));

            for child in direct_type_children(ty).into_iter().rev() {
                match states[position(child.raw())?] {
                    VisitState::Unvisited => pending.push((child.raw(), false)),
                    VisitState::Visiting => return Err(InterfaceTypeGraphError::Cycle(child.raw())),
                    VisitState::Complete(_) => {}
                }
            }
        }
    }

    Ok(maximum)
}

fn direct_type_children(ty: &InterfaceType) -> Vec<InterfaceTypeId> {
    match ty {
        InterfaceType::Tuple(elements) => elements.to_vec(),
        InterfaceType::Array { element, .. }
        | InterfaceType::FlexibleArray(element)
        | InterfaceType::Slice(element)
        | InterfaceType::Generator(element)
        | InterfaceType::Nullable(element)
        | InterfaceType::Borrow { target: element, .. } => vec![*element],
        InterfaceType::OwnedIndirection { storage, target } => vec![*storage, *target],
        InterfaceType::Callable(callable) => callable
            .parameters()
            .iter()
            .map(|parameter| parameter.ty())
            .chain([callable.result()])
            .collect(),
        InterfaceType::Error
        | InterfaceType::ExactInteger { .. }
        | InterfaceType::Named { .. }
        | InterfaceType::TypeParameter(_)
        | InterfaceType::ContextualSelf(_)
        | InterfaceType::TraitView(_) => Vec::new(),
        InterfaceType::TypeValuedMemberProjection { subject, .. } => vec![*subject],
    }
}
