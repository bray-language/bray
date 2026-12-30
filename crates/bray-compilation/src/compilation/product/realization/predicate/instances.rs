use super::super::super::specialization::ConcreteCodegenInstance;
use super::super::support::invocation_signature;
use super::super::synthetic::CompilationSyntheticLoweringContext;
use crate::compilation::{CodegenPreparationError, Compilation};
use crate::fact::CancellationToken;
use bray_base::StableDigestHasher;
use bray_codegen::{CodegenCallableSignature, CodegenParameterMapping, CodegenResultMapping};
use bray_ir::{MirPredicateReference, MirUnit, MirUnitId, MirUnitKey};
use bray_symbols::{CallableAbi, CallableExecution, PredicateDefinitionSymbolId};
use std::hash::{Hash, Hasher};

impl Compilation {
    pub(in crate::compilation::product) fn concrete_codegen_predicate(
        &self,
        owner: &ConcreteCodegenInstance,
        operation: &bray_ir::MirOperationKind,
        reference: &MirPredicateReference,
        cancellation: &CancellationToken,
    ) -> Result<ConcreteCodegenInstance, CodegenPreparationError> {
        let (context, reference) = match reference {
            MirPredicateReference::Clause { callable, ordinal } => {
                if let bray_ir::MirOperationKind::Call(call) = operation
                    && let Some(requirement) = call.trait_dispatch()
                {
                    return self.dispatched_clause(owner, (*callable, *ordinal), requirement, cancellation);
                }

                // A body that checks its own postconditions passes on the implementation that it runs for, which gives a
                // trait's default body its `Self`.
                let implementation = owner.contextual_self_witness().filter(|_| {
                    owner
                        .callable_instance()
                        .is_some_and(|own| own.definition() == callable.instance().definition())
                });

                let callee =
                    self.concrete_codegen_constant_function(owner, &callable.instance(), implementation, cancellation)?;

                let instance = callee
                    .callable_instance()
                    .expect("selected requirement retains its callable instance");

                (
                    callee,
                    MirPredicateReference::Clause {
                        callable: bray_ir::MirCallableReference::new(instance, callable.abi()),
                        ordinal: *ordinal,
                    },
                )
            }
            MirPredicateReference::Condition { condition, input_types } => {
                let condition = self.instance_arguments(owner, cancellation)?.constant_term(*condition)?;

                let types = input_types
                    .iter()
                    .map(|ty| self.concrete_codegen_type(*ty, owner.substitution(), Some(owner), cancellation))
                    .collect::<Result<Vec<_>, _>>()?;

                // Substitution is complete here. Retaining the caller's mapping would give
                // equal condition keys different realizations and duplicate closed helpers.
                let key = self.predicate_key(
                    MirPredicateReference::condition(condition, types),
                    &bray_codegen::CodegenSpecialization::NonGeneric,
                    cancellation,
                )?;

                return Ok(ConcreteCodegenInstance::closed_helper(owner, MirUnitKey::Predicate(key)));
            }
            MirPredicateReference::Predicate(predicate) => {
                let mut predicate = self.instance_arguments(owner, cancellation)?.predicate(*predicate)?;
                let mut contextual_self = None;

                if let Some(requirement) = predicate.requirement() {
                    let implementation = self.codegen_implementation(requirement, cancellation)?;

                    predicate = self
                        .implemented_predicate(predicate, implementation, cancellation)?
                        .expect("a checked implementation has the predicates of its trait");

                    // The body of a trait's own predicate speaks of the type that the implementation is for.
                    if matches!(predicate.definition(), PredicateDefinitionSymbolId::TraitMember(_)) {
                        contextual_self = Some(self.contextual_self_witness(implementation, cancellation)?);
                    }
                }

                let substitution = self.realize_codegen_substitution(predicate.substitution())?;

                let reference = MirPredicateReference::Predicate(bray_symbols::PredicateInstanceData::new(
                    predicate.definition(),
                    substitution,
                ));

                let specialization = self.codegen_specialization(substitution)?;
                let key = self.predicate_key(reference, &specialization, cancellation)?;

                return Ok(ConcreteCodegenInstance::specialized_helper(
                    MirUnitKey::Predicate(key),
                    substitution,
                    specialization,
                    contextual_self,
                    owner.key().target().clone(),
                ));
            }
        };

        let key = self.predicate_key(reference, context.key().specialization(), cancellation)?;

        Ok(ConcreteCodegenInstance::inherited_helper(&context, MirUnitKey::Predicate(key)))
    }

    /// Returns the check of a condition of a trait member that a call dispatches to.
    fn dispatched_clause(
        &self,
        owner: &ConcreteCodegenInstance,
        (callable, ordinal): (bray_ir::MirCallableReference, bray_symbols::SymbolOrdinal),
        requirement: bray_symbols::ImplementationRequirementKey,
        cancellation: &CancellationToken,
    ) -> Result<ConcreteCodegenInstance, CodegenPreparationError> {
        let (instance, implementation) =
            self.concrete_codegen_dispatched_declaration(owner, callable.instance(), requirement, cancellation)?;

        let substitution = self.realize_codegen_substitution(instance.substitution())?;
        let instance = bray_symbols::CallableInstanceData::new(instance.definition(), substitution);

        let reference = MirPredicateReference::Clause {
            callable: bray_ir::MirCallableReference::new(instance, callable.abi()),
            ordinal,
        };

        let specialization = self.codegen_specialization(instance.substitution())?;
        let key = self.predicate_key(reference, &specialization, cancellation)?;

        Ok(ConcreteCodegenInstance::specialized_helper(
            MirUnitKey::Predicate(key),
            instance.substitution(),
            specialization,
            Some(self.contextual_self_witness(implementation, cancellation)?),
            owner.key().target().clone(),
        ))
    }

    pub(in crate::compilation::product) fn codegen_predicate_mir(
        &self,
        instance: &ConcreteCodegenInstance,
        unit: MirUnitId,
        cancellation: &CancellationToken,
    ) -> Result<MirUnit, CodegenPreparationError> {
        let MirUnitKey::Predicate(key) = instance.key().template() else {
            panic!("predicate body retains its predicate identity");
        };

        let context = CompilationSyntheticLoweringContext::new(self, Some(instance), cancellation)?;

        bray_lowering::lower_predicate(&context, key, unit, instance.key().target())
    }

    pub(in crate::compilation::product::realization) fn codegen_predicate_signature(
        &self,
        instance: &ConcreteCodegenInstance,
        reference: &MirPredicateReference,
        cancellation: &CancellationToken,
    ) -> Result<CodegenCallableSignature, CodegenPreparationError> {
        let parameters = self
            .predicate_input_types(reference, cancellation)?
            .into_iter()
            .map(|ty| {
                let ty = self.concrete_codegen_type(ty, instance.substitution(), Some(instance), cancellation)?;

                Ok(CodegenParameterMapping::direct(ty, None, []))
            })
            .collect::<Result<Vec<_>, CodegenPreparationError>>()?;

        Ok(invocation_signature(
            CodegenCallableSignature::new(
                parameters,
                CodegenResultMapping::direct(
                    self.codegen_representation_type(bray_compiler_known::RepresentationRole::ScalarBool)?,
                    None,
                    [],
                ),
                CallableAbi::Bray,
                false,
            ),
            bray_symbols::CallableInvocation::Bray,
            CallableExecution::Synchronous,
        ))
    }
}

impl Compilation {
    fn predicate_key(
        &self,
        reference: bray_ir::MirPredicateReference,
        specialization: &bray_codegen::CodegenSpecialization,
        cancellation: &CancellationToken,
    ) -> Result<bray_ir::MirPredicateKey, CodegenPreparationError> {
        use crate::compilation::product::specialization::identity::content::{
            StructuralSemanticValue, structural_semantic_identity,
        };

        let context = self.binding_context(cancellation)?;
        let values = self.semantic_value_store()?;
        let mut hasher = StableDigestHasher::new();

        hasher.write(b"bray.codegen-predicate-key.v1");

        match &reference {
            bray_ir::MirPredicateReference::Clause { callable, ordinal } => {
                hasher.write_u8(0);

                self.portable_codegen_symbol_key(&context, callable.instance().definition().symbol())?
                    .hash(&mut hasher);

                ordinal.hash(&mut hasher);
                callable.abi().hash(&mut hasher);
            }
            bray_ir::MirPredicateReference::Predicate(predicate) => {
                hasher.write_u8(1);

                self.portable_codegen_symbol_key(&context, predicate.definition().into_any())?
                    .hash(&mut hasher);
            }
            bray_ir::MirPredicateReference::Condition { condition, input_types } => {
                hasher.write_u8(2);

                structural_semantic_identity(values, &context, StructuralSemanticValue::ConstantTerm(*condition))?
                    .hash(&mut hasher);

                input_types.len().hash(&mut hasher);

                for ty in input_types.iter() {
                    structural_semantic_identity(values, &context, StructuralSemanticValue::Type(*ty))?
                        .hash(&mut hasher);
                }
            }
        }

        specialization.hash(&mut hasher);

        Ok(bray_ir::MirPredicateKey::new(hasher.finalize(), reference))
    }
}
