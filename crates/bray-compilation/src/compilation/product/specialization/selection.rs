use bray_codegen::{CodegenInstanceKey, CodegenSpecialization, DemandedCallableInstance};
use bray_ir::{MirGeneratedLifecycleKey, MirGeneratedLifecycleRole, MirHelperReference, MirUnitKey};
use bray_symbols::{
    CallableInstanceData, ExactSymbolId, GenericSubstitutionId, ImplementationInstanceId, ImplementationRequirementKey,
    StaticInstanceKey, StaticReferenceSelection, TraitCallableMemberSymbolId,
};

use super::instance::ConcreteCodegenInstance;
use super::kept::CallSelection;
use crate::compilation::CodegenPreparationError;
use crate::compilation::Compilation;
use crate::compilation::implementation::{
    implementation_callable_instance, implementation_fulfillments, implementation_instance_requirement,
};
use crate::compilation::product::specialization::identity::encoding::structural_type_identity;
use crate::compilation::product::{ProductDataKind, ProductQueryContext, ProductQueryFailure};
use crate::fact::{CancellationToken, FactQueryError};

#[derive(Clone)]
pub(in crate::compilation::product) enum ConcreteCodegenCallee {
    Instance(ConcreteCodegenInstance),
    Conversion(bray_ir::SelectedConversion),
}

type ConcreteStaticSelection = (StaticInstanceKey, CodegenSpecialization);

impl Compilation {
    pub(in crate::compilation::product) fn concrete_codegen_static_selection(
        &self,
        owner: &ConcreteCodegenInstance,
        reference: &StaticReferenceSelection,
        cancellation: &CancellationToken,
    ) -> Result<ConcreteStaticSelection, CodegenPreparationError> {
        let declaration = reference.template().declaration();

        let (substitution, witnesses) = if reference.closed_instance().is_some() {
            (reference.substitution(), reference.selected_witnesses().to_vec())
        } else {
            let mut arguments = self.instance_arguments(owner, cancellation)?;

            let selected_witnesses = match owner.static_instance() {
                Some(own)
                    if reference.selected_witnesses().is_empty() && own.template().declaration() == declaration =>
                {
                    own.selected_witnesses()
                }
                _ => reference.selected_witnesses(),
            };

            let witnesses = selected_witnesses
                .iter()
                .map(|witness| self.realize_codegen_witness(arguments.implementation(*witness)?))
                .collect::<Result<_, CodegenPreparationError>>()?;

            (arguments.substitution(reference.substitution())?, witnesses)
        };

        let substitution = self.realize_codegen_substitution(substitution)?;
        let instance = StaticInstanceKey::new(declaration, substitution, witnesses, reference.target().clone());
        let specialization = self.codegen_specialization(substitution)?;

        Ok((instance, specialization))
    }

    pub(in crate::compilation::product) fn concrete_codegen_lifecycle(
        &self,
        reference: MirHelperReference,
    ) -> Result<ConcreteCodegenInstance, CodegenPreparationError> {
        let reference = self.canonical_lifecycle_reference(reference, &self.state.cancellation)?;

        let role = MirGeneratedLifecycleRole::from_reference(&reference).unwrap_or_else(|| {
            panic!("checked native MissingHelperInstance contract failed: {:?}", reference);
        });

        let ty = reference.lifecycle_type().unwrap_or_else(|| {
            panic!("checked native MissingHelperInstance contract failed: {:?}", reference);
        });

        let binding_context = self.binding_context(&self.state.cancellation)?;

        let identity = structural_type_identity(self.semantic_value_store()?, &binding_context, ty)?;

        let key = CodegenInstanceKey::new(
            MirUnitKey::GeneratedLifecycle(MirGeneratedLifecycleKey::new(role, identity).with_execution(
                if matches!(reference, MirHelperReference::LifecycleFrame { .. }) {
                    bray_symbols::CallableExecution::Asynchronous
                } else {
                    bray_symbols::CallableExecution::Synchronous
                },
            )),
            CodegenSpecialization::NonGeneric,
            self.mir_target(),
        );

        let context = ProductQueryContext::Instance(key.clone());

        ConcreteCodegenInstance::try_generated_lifecycle(key, reference).ok_or_else(|| {
            panic!(
                "product Conflict construction failed: context={:?}, data={:?}",
                context,
                ProductDataKind::GeneratedLifecycleInstance
            );
        })
    }

    pub(in crate::compilation::product) fn concrete_codegen_callable(
        &self,
        callable: CallableInstanceData,
        cancellation: &CancellationToken,
    ) -> Result<ConcreteCodegenInstance, CodegenPreparationError> {
        self.concrete_codegen_callable_with_context(callable, None, None, cancellation)
    }

    fn concrete_codegen_callable_with_context(
        &self,
        callable: CallableInstanceData,
        contextual_self_witness: Option<ImplementationInstanceId>,
        default_provider: Option<bray_symbols::DefaultValueProvider>,
        cancellation: &CancellationToken,
    ) -> Result<ConcreteCodegenInstance, CodegenPreparationError> {
        cancellation.check()?;

        let substitution = self.own_choices_of(callable, cancellation)?;
        let substitution = self.realize_codegen_substitution(substitution)?;
        let callable = CallableInstanceData::new(callable.definition(), substitution);
        let callable = self.called_function(callable, cancellation)?;

        let template = match default_provider {
            Some(provider) => self.runtime_default_template(
                provider.symbol(),
                &MirHelperReference::DefaultValue(provider),
                cancellation,
            )?,
            None => self.codegen_callable_template(callable.definition(), cancellation)?,
        };

        let specialization = self.codegen_specialization(callable.substitution())?;

        let contextual_self = contextual_self_witness
            .map(|implementation| self.contextual_self_witness(implementation, cancellation))
            .transpose()?;

        let target = self.mir_target();

        if default_provider.is_some() {
            return Ok(ConcreteCodegenInstance::specialized_helper(
                template,
                substitution,
                specialization,
                contextual_self,
                target,
            ));
        }

        Ok(ConcreteCodegenInstance::callable(
            template,
            callable,
            specialization,
            contextual_self,
            target,
        ))
    }

    /// Returns the arguments of a callable with the choices for its own constraints and those of the declaration that
    /// contains it. A call through a trait also knows what satisfies the constraints of the trait, but the function is the
    /// same one that other calls reach.
    fn own_choices_of(
        &self,
        callable: CallableInstanceData,
        cancellation: &CancellationToken,
    ) -> Result<GenericSubstitutionId, FactQueryError> {
        let values = self.semantic_value_store()?;
        let data = values.generic_substitution_data(callable.substitution());

        if data.choices().is_empty() {
            return Ok(callable.substitution());
        }

        let declarations = self
            .constrained_declarations(callable.definition().symbol(), cancellation)?
            .collect::<Vec<_>>();

        // The nested choices are shared.
        let choices = data
            .choices()
            .iter()
            .filter(|choice| declarations.contains(&choice.constraint().declaration()))
            .cloned();

        values
            .intern_generic_substitution(data.clone().with_choices(choices))
            .map_err(FactQueryError::SemanticValueStore)
    }

    pub(in crate::compilation::product) fn concrete_codegen_callee(
        &self,
        owner: &ConcreteCodegenInstance,
        demand: &DemandedCallableInstance,
        default_provider: Option<bray_symbols::DefaultValueProvider>,
        cancellation: &CancellationToken,
    ) -> Result<ConcreteCodegenCallee, CodegenPreparationError> {
        // The kept calls outlive the bodies that this one comes from.
        let call = CallSelection {
            owner: owner.key().clone(),
            callable: demand.selection().clone(),
            default_provider,
        };

        let callee = self.state.codegen_selections.callee(call, || {
            self.concrete_codegen_selected_callee(owner, demand, default_provider, cancellation)
        })?;

        Ok(match callee {
            ConcreteCodegenCallee::Instance(callee) if demand.completes_directly() => {
                ConcreteCodegenCallee::Instance(callee.with_direct_completion(true))
            }
            callee => callee,
        })
    }

    fn concrete_codegen_selected_callee(
        &self,
        owner: &ConcreteCodegenInstance,
        demand: &DemandedCallableInstance,
        default_provider: Option<bray_symbols::DefaultValueProvider>,
        cancellation: &CancellationToken,
    ) -> Result<ConcreteCodegenCallee, CodegenPreparationError> {
        if demand.trait_dispatch().is_some() {
            return self.concrete_codegen_generic_callee(owner, demand, default_provider, cancellation);
        }

        let callable = self
            .instance_arguments(owner, cancellation)?
            .callable(demand.reference().instance())?;

        let callable = self.normalize_codegen_callable_arguments(callable, owner, cancellation)?;

        self.concrete_codegen_callable_with_context(callable, None, default_provider, cancellation)
            .map(ConcreteCodegenCallee::Instance)
    }

    /// Returns a trait's own declaration of the member that a call dispatches to, with the implementation that the call
    /// reaches. The conditions that the trait member states speak of that implementation.
    pub(in crate::compilation::product) fn concrete_codegen_dispatched_declaration(
        &self,
        owner: &ConcreteCodegenInstance,
        callable: CallableInstanceData,
        requirement: ImplementationRequirementKey,
        cancellation: &CancellationToken,
    ) -> Result<(CallableInstanceData, ImplementationInstanceId), CodegenPreparationError> {
        let mut arguments = self.instance_arguments(owner, cancellation)?;
        let substitution = arguments.member(callable.substitution(), requirement)?;
        let requirement = arguments.requirement(requirement)?;
        let requirement = self.normalize_codegen_requirement(requirement, cancellation)?;
        let implementation = self.codegen_implementation(requirement, cancellation)?;
        let substitution = self.stated_member_use(substitution, requirement, None, cancellation)?;
        let declaration = CallableInstanceData::new(callable.definition(), substitution);

        Ok((
            self.normalize_codegen_callable_arguments(declaration, owner, cancellation)?,
            implementation,
        ))
    }

    fn concrete_codegen_generic_callee(
        &self,
        owner: &ConcreteCodegenInstance,
        demand: &DemandedCallableInstance,
        default_provider: Option<bray_symbols::DefaultValueProvider>,
        cancellation: &CancellationToken,
    ) -> Result<ConcreteCodegenCallee, CodegenPreparationError> {
        let requirement = demand
            .trait_dispatch()
            .expect("generic callable demand retains checked dispatch");

        let values = self.semantic_value_store()?;
        let binding_context = self.binding_context(cancellation)?;

        if let Some(target) = demand.conversion() {
            let mut arguments = self.instance_arguments(owner, cancellation)?;
            let requirement = self.normalize_codegen_requirement(arguments.requirement(requirement)?, cancellation)?;
            let target = arguments.ty(target)?;
            let context = crate::compilation::checker::CompilationCheckerContext::new(binding_context);

            // A built-in conversion has no implementation.
            if let Some(conversion) =
                bray_checker::built_in_conversion_plan_for_context(&context, requirement.subject(), target)
                    .map_err(FactQueryError::from)?
            {
                return Ok(ConcreteCodegenCallee::Conversion(conversion));
            }
        }

        let (declaration, witness) = self.concrete_codegen_dispatched_declaration(
            owner,
            demand.reference().instance(),
            requirement,
            cancellation,
        )?;

        if default_provider.is_some() {
            return self
                .concrete_codegen_callable_with_context(declaration, Some(witness), default_provider, cancellation)
                .map(ConcreteCodegenCallee::Instance);
        }

        let member_symbol = declaration.definition().symbol();

        let member = TraitCallableMemberSymbolId::try_from_any(member_symbol)
            .expect("checked generic dispatch selects a trait callable member");

        let member = crate::compilation::trait_refinement::refined_trait_member(&binding_context, member)?;

        let implementation = values.implementation_instance_data(witness);

        let fulfillments = implementation_fulfillments(&binding_context, implementation.definition())?;

        let provided = implementation_instance_requirement(&binding_context, witness)?;
        let application = values.trait_application_data(provided.trait_application());

        let callable = implementation_callable_instance(
            &binding_context,
            fulfillments.callables,
            member,
            application.substitution(),
            implementation.substitution(),
        )?;

        let Some(callable) = callable else {
            return Err(ProductQueryFailure::missing(
                ProductQueryContext::Implementation(witness),
                ProductDataKind::CallableFulfillment,
            )
            .into());
        };

        let selected = crate::compilation::implementation::instantiate_implementation_member(
            &binding_context,
            callable.instance(),
            declaration,
        )?;

        let selected = self.normalize_codegen_callable_arguments(selected, owner, cancellation)?;

        self.concrete_codegen_callable_with_context(
            selected,
            callable.uses_trait_default().then_some(witness),
            None,
            cancellation,
        )
        .and_then(|callee| self.entered_through_trait(callee, cancellation))
        .map(ConcreteCodegenCallee::Instance)
    }

    /// Returns the definition of a function that a call enters through a trait. It is a definition of its own only when
    /// the function asserts something that the trait doesn't state.
    pub(in crate::compilation::product) fn entered_through_trait(
        &self,
        callee: ConcreteCodegenInstance,
        cancellation: &CancellationToken,
    ) -> Result<ConcreteCodegenInstance, CodegenPreparationError> {
        let Some(callable) = callee.callable_instance() else {
            return Ok(callee);
        };

        let checked = crate::compilation::implementation::entry_checked_requirements(
            &self.binding_context(cancellation)?,
            callable.definition().callable_symbol(),
        )
        .map_err(crate::compilation::binder::binding_query_error)?;

        Ok(if checked.is_empty() {
            callee
        } else {
            callee.with_entry_checks()
        })
    }

    pub(in crate::compilation::product) fn concrete_codegen_callable_data(
        &self,
        owner: &ConcreteCodegenInstance,
        callable: &CallableInstanceData,
        cancellation: &CancellationToken,
    ) -> Result<ConcreteCodegenInstance, CodegenPreparationError> {
        self.concrete_codegen_constant_function(owner, callable, None, cancellation)
    }

    /// Returns the function that a constant holds. `implementation` is the one that keeps its body from the trait.
    pub(in crate::compilation::product) fn concrete_codegen_constant_function(
        &self,
        owner: &ConcreteCodegenInstance,
        callable: &CallableInstanceData,
        implementation: Option<ImplementationInstanceId>,
        cancellation: &CancellationToken,
    ) -> Result<ConcreteCodegenInstance, CodegenPreparationError> {
        let mut arguments = self.instance_arguments(owner, cancellation)?;

        let implementation = implementation
            .map(|implementation| arguments.implementation(implementation))
            .transpose()?;

        let callable = arguments.callable(*callable)?;
        let callable = self.normalize_codegen_callable_arguments(callable, owner, cancellation)?;

        self.concrete_codegen_callable_with_context(callable, implementation, None, cancellation)
    }
}
