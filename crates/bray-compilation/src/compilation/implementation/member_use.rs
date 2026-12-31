//! What satisfies the constraints of a trait's member at each use of the member.

use bray_bound_tree::{CheckedTemplate, CheckedTemplateDispatch};
use bray_symbols::{
    CallImplementation, CallableInstanceData, ConstantTermData, ConstraintReference, GenericSubstitutionId,
    ImplementationInstanceData, ImplementationRequirementKey, ImplementationSymbolId, SatisfiedConstraint,
};

use super::{ConstrainingScope, implementation_instance_requirement};
use crate::compilation::Compilation;
use crate::compilation::binder::binding_query_error;
use crate::fact::{CancellationToken, FactQueryError};

impl Compilation {
    /// Returns the arguments of a trait's member for a use through `requirement`, with what satisfies the constraints that
    /// are about the `Self` of the trait. The use knows which type `Self` stands for, so it states them.
    pub(in crate::compilation) fn stated_member_use(
        &self,
        member: GenericSubstitutionId,
        requirement: ImplementationRequirementKey,
        scope: Option<ConstrainingScope>,
        cancellation: &CancellationToken,
    ) -> Result<GenericSubstitutionId, FactQueryError> {
        let values = self.semantic_value_store()?;
        let data = values.generic_substitution_data(member);
        let mut choices = data.choices().to_vec();

        for constraint in self.constraint_requirements(data.owner(), member, cancellation)?.value() {
            let reference = ConstraintReference::new(data.owner(), constraint.position);

            if data.choice(&reference).is_some() || !self.is_about_trait_self(constraint.constraint, cancellation)? {
                continue;
            }

            let context = self
                .binding_context(cancellation)?
                .enclosing_self_type_context(data.owner().symbol())
                .map_err(binding_query_error)?
                .expect("a member of a trait has a `Self`");

            let required = ImplementationRequirementKey::new(
                values.substitute_contextual_self(constraint.required.subject(), context, requirement.subject())?,
                values.substitute_contextual_self_in_application(
                    constraint.required.trait_application(),
                    context,
                    requirement.subject(),
                )?,
            );

            let required = self.with_self_subjects(required, cancellation)?;
            let required = self.with_member_types(required, cancellation)?;
            let choice = self.constraint_choice(required, scope, cancellation)?;

            choices.extend(choice.map(|choice| SatisfiedConstraint::new(reference, choice)));
        }

        if choices.len() == data.choices().len() {
            return Ok(member);
        }

        values
            .intern_generic_substitution(data.clone().with_choices(choices))
            .map_err(FactQueryError::SemanticValueStore)
    }

    fn stated_member_call(
        &self,
        member: GenericSubstitutionId,
        implementation: CallImplementation,
        scope: Option<ConstrainingScope>,
        cancellation: &CancellationToken,
    ) -> Result<GenericSubstitutionId, FactQueryError> {
        let requirement = match implementation {
            CallImplementation::Required(requirement) => requirement,
            CallImplementation::Selected(implementation) => {
                implementation_instance_requirement(&self.binding_context(cancellation)?, implementation)?
            }
        };

        self.stated_member_use(member, requirement, scope, cancellation)
    }

    /// States what the use of a trait's member in a term satisfies the constraints of the member with. Returns nothing
    /// for a term that uses none.
    pub(in crate::compilation) fn stated_member_term(
        &self,
        term: &ConstantTermData,
        scope: Option<ConstrainingScope>,
        cancellation: &CancellationToken,
    ) -> Result<Option<ConstantTermData>, FactQueryError> {
        let values = self.semantic_value_store()?;
        let state = |member, implementation| self.stated_member_call(member, implementation, scope, cancellation);

        // The arguments of a term are shared.
        let mut stated = term.clone();

        match &mut stated {
            ConstantTermData::Call { callable, implementation: Some(implementation), .. } => {
                let instance = values.callable_instance_data(*callable);
                let substitution = state(instance.substitution(), *implementation)?;

                *callable = values
                    .intern_callable_instance(CallableInstanceData::new(instance.definition(), substitution))
                    .map_err(FactQueryError::SemanticValueStore)?;
            }
            ConstantTermData::DefaultValue {
                substitution, implementation: Some(implementation), ..
            } => *substitution = state(*substitution, *implementation)?,
            _ => return Ok(None),
        }

        Ok(Some(stated))
    }

    /// States what each use of a trait's member in a template satisfies the constraints of the member with.
    pub(super) fn stated_member_template(
        &self,
        template: CheckedTemplate,
        scope: Option<ConstrainingScope>,
        cancellation: &CancellationToken,
    ) -> Result<CheckedTemplate, FactQueryError> {
        template.with_operations(|operation| {
            operation.with_member_arguments(|member, dispatch| {
                let implementation = match dispatch {
                    CheckedTemplateDispatch::Requirement(requirement) => CallImplementation::Required(*requirement),
                    CheckedTemplateDispatch::Implementation(implementation, substitution) => {
                        let implementation = ImplementationSymbolId::try_from_any(*implementation)
                            .expect("a checked dispatch names an implementation");

                        self.semantic_value_store()?
                            .intern_implementation_instance(ImplementationInstanceData::new(
                                implementation,
                                *substitution,
                            ))
                            .map(CallImplementation::Selected)
                            .map_err(FactQueryError::SemanticValueStore)?
                    }
                };

                self.stated_member_call(*member, implementation, scope, cancellation)
            })
        })
    }
}
