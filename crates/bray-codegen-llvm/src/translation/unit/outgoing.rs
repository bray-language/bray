use super::core::UnitTranslator;
use super::support::llvm;
use bray_codegen::{CodegenCleanupRequirement, CodegenFailure};
use bray_ir::{MirOperationId, MirRuntimeReference};
use bray_runtime_interface::RuntimeAbiRole;
use inkwell::values::PointerValue;

impl<'context, 'module, 'request, 'types> UnitTranslator<'context, 'module, 'request, 'types> {
    fn outgoing_requirements(&self, operation: MirOperationId) -> &'request [CodegenCleanupRequirement] {
        self.request
            .mappings()
            .operation(self.instance.key(), operation)
            .and_then(bray_codegen::CodegenOperationMapping::outgoing_requirements)
            .expect("checked MIR translation requires outgoing requirements")
    }

    /// Takes the storage of the frame of the root.
    pub(super) fn admit_root_frame(
        &mut self,
        root: &bray_ir::BoundUnitKey,
        outcome: PointerValue<'context>,
    ) -> Result<(), CodegenFailure> {
        let descriptor = crate::mapping::cleanup::storage_descriptor(
            self.module,
            self.request.mappings(),
            self.request.unit().executable_root_instance(root),
        );

        self.admit_frame(descriptor.as_pointer_value(), outcome)
    }

    /// Takes the storage that the next call of an async function gives its frame, or leaves a failure in `outcome`.
    fn admit_frame(
        &mut self,
        descriptor: PointerValue<'context>,
        outcome: PointerValue<'context>,
    ) -> Result<(), CodegenFailure> {
        // A run keeps the storage of the frames that ended in it, and only the body of a frame knows its run.
        let invocation = if self.frame_context().is_some() && !self.frame_broadcast {
            self.frame_progress()
        } else {
            descriptor.get_type().const_null()
        };

        let claim = self.frame_claim()?;

        self.invoke_native_runtime(
            MirRuntimeReference::new(RuntimeAbiRole::FrameAdmission, self.unit.target().runtime_abi()),
            &[
                descriptor.into(),
                invocation.into(),
                claim.into(),
                outcome.into(),
            ],
        )?;

        Ok(())
    }

    /// Takes the storage of a cleanup frame, which the value that ends has secured.
    pub(super) fn claim_secured_frame(&mut self, operation: MirOperationId) -> Result<(), CodegenFailure> {
        let mappings = self.request.mappings();

        let helper = mappings
            .operation(self.instance.key(), operation)
            .and_then(|mapping| mapping.helpers().first())
            .and_then(bray_codegen::CodegenHelperMapping::symbol);

        let callee = match helper {
            Some(bray_codegen::CodegenSymbolKey::Instance(callee)) => callee,
            _ => mappings
                .callable(self.instance.key(), bray_codegen::CodegenCallSite::Operation(operation))
                .and_then(bray_codegen::CodegenCallableMapping::instance)
                .expect("a cleanup call selects the function that creates its frame"),
        };

        let descriptor = crate::mapping::cleanup::storage_descriptor(self.module, mappings, callee);
        let claim = self.frame_claim()?;

        self.invoke_native_runtime(
            MirRuntimeReference::new(RuntimeAbiRole::FrameClaim, self.unit.target().runtime_abi()),
            &[descriptor.as_pointer_value().into(), claim.into()],
        )?;

        Ok(())
    }

    /// Returns the address of the storage and the record that the next frame of this unit gets.
    pub(super) fn frame_claim(&mut self) -> Result<PointerValue<'context>, CodegenFailure> {
        if let Some(claim) = self.frame_claim {
            return Ok(claim);
        }

        let ty = crate::mapping::frame::claim_type(self.types.context(), self.request.target());
        let claim = self.allocate_temporary(ty, "frame.claim")?;

        self.frame_claim = Some(claim);

        Ok(claim)
    }

    pub(super) fn outgoing_capacity(&self, operation: MirOperationId) -> u32 {
        u32::try_from(self.outgoing_requirements(operation).len())
            .expect("outgoing requirement count must fit native ABI")
    }

    pub(super) fn translate_outgoing(
        &mut self,
        operation: MirOperationId,
        owner: &bray_ir::MirOutgoingOwner,
        runtime: MirRuntimeReference,
    ) -> Result<(), CodegenFailure> {
        if runtime.role() == RuntimeAbiRole::FrameAdmission {
            return self.translate_frame_admission(operation, owner);
        }

        let capacity = self.outgoing_capacity(operation);

        if capacity == 0 {
            return Ok(());
        }

        let frames = match owner {
            bray_ir::MirOutgoingOwner::FrameFactory(_) => panic!("only a frame admission names a factory: {owner:?}"),
            bray_ir::MirOutgoingOwner::Value(_)
            | bray_ir::MirOutgoingOwner::Contents(_)
            | bray_ir::MirOutgoingOwner::Invocation { .. } => crate::mapping::cleanup::frames(
                self.module,
                &self.builder,
                self.outgoing_requirements(operation),
                self.types,
            )?,
            bray_ir::MirOutgoingOwner::Held(_) | bray_ir::MirOutgoingOwner::Unused(_) => {
                panic!("expansion replaces {owner:?} before translation")
            }
        };

        let waits = matches!(
            runtime.role(),
            RuntimeAbiRole::WaitingAdmission | RuntimeAbiRole::WaitingDischarge
        )
        .then(|| {
            let waits = self
                .outgoing_requirements(operation)
                .iter()
                .filter(|requirement| requirement.waits())
                .count();

            u64::try_from(waits).expect("the number of waits fits")
        });

        let records = self.pointer_integer_type().const_int(u64::from(capacity), false);

        let mut arguments = vec![records.into(), frames.into()];

        if let Some(waits) = waits {
            arguments.push(self.pointer_integer_type().const_int(waits, false).into());
        }

        if matches!(
            runtime.role(),
            RuntimeAbiRole::OutgoingAdmission | RuntimeAbiRole::WaitingAdmission
        ) {
            let context = self.checked_call_panic_report_context()?;

            self.set_pending_call_context(context)?;

            arguments.push(context.into());
        }

        self.invoke_runtime(runtime, &arguments)?;

        Ok(())
    }

    fn translate_frame_admission(
        &mut self,
        operation: MirOperationId,
        owner: &bray_ir::MirOutgoingOwner,
    ) -> Result<(), CodegenFailure> {
        let descriptor = match owner {
            bray_ir::MirOutgoingOwner::FrameFactory(callee) => {
                let factory = super::support::pointer_value(self.operand(callee)?)
                    .expect("asynchronous callable values retain their immutable factory record");

                crate::mapping::frame::factory_field(self.types.context(), &self.builder, factory, 1)?
            }
            _ => {
                let [callee] = self.outgoing_requirements(operation) else {
                    panic!("an admitted async call creates one frame: {owner:?}");
                };

                crate::mapping::cleanup::storage_descriptor(self.module, self.request.mappings(), callee.callable())
                    .as_pointer_value()
            }
        };

        let context = self.checked_call_panic_report_context()?;

        self.set_pending_call_context(context)?;

        self.admit_frame(descriptor, context)
    }

    /// Lets the report of a failed cleanup call keep the record that its owner secured.
    pub(super) fn keep_outgoing_record(&mut self, checks_call_outcome: bool) -> Result<(), CodegenFailure> {
        let outcome = self
            .pending_call_panic_report_context
            .expect("a cleanup call that can fail has an outcome");

        let context = self.types.context();
        let ty = crate::native::run_outcome_type(context, self.request.target());
        let state_pointer = llvm(self.builder.build_struct_gep(ty, outcome, 0, "cleanup.outcome.state"))?;

        let state = llvm(
            self.builder
                .build_load(context.i32_type(), state_pointer, "cleanup.outcome.state"),
        )?
        .into_int_value();

        let failed = super::native_run_failed(&self.builder, state)?;
        let keep = context.append_basic_block(self.function, "cleanup.record.keep");
        let continued = context.append_basic_block(self.function, "cleanup.record.continue");

        crate::translation::panic::build_failure_branch(context, &self.builder, failed, keep, continued)?;

        self.builder.position_at_end(keep);

        self.invoke_runtime(
            MirRuntimeReference::new(RuntimeAbiRole::OutgoingRetention, self.unit.target().runtime_abi()),
            &[outcome.into()],
        )?;

        llvm(self.builder.build_unconditional_branch(continued))?;
        self.builder.position_at_end(continued);

        if !checks_call_outcome {
            // The record still depends on the outcome when checked guarantees omit a later MIR outcome terminator.
            self.pending_call_panic_report_context = None;
        }

        Ok(())
    }
}
