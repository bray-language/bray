use super::core::UnitTranslator;
use super::support::llvm;
use bray_codegen::{CodegenCleanupRequirement, CodegenFailure};
use bray_ir::{MirOperationId, MirRuntimeReference};
use bray_runtime_interface::RuntimeAbiRole;
use inkwell::values::{BasicValueEnum, PointerValue};

impl<'context, 'module, 'request, 'types> UnitTranslator<'context, 'module, 'request, 'types> {
    fn outgoing_requirements(&self, operation: MirOperationId) -> &'request [CodegenCleanupRequirement] {
        self.request
            .mappings()
            .operation(self.instance.key(), operation)
            .and_then(bray_codegen::CodegenOperationMapping::outgoing_requirements)
            .expect("checked MIR translation requires outgoing requirements")
    }

    /// Secures the frame of the root and returns the arguments that discharge it.
    pub(super) fn admit_root_frame(
        &mut self,
        root: &bray_ir::BoundUnitKey,
        outcome: PointerValue<'context>,
    ) -> Result<[BasicValueEnum<'context>; 2], CodegenFailure> {
        let descriptor = crate::mapping::cleanup::storage_descriptor(
            self.module,
            self.request.mappings(),
            self.request.unit().executable_root_instance(root),
        );

        let records = self.pointer_integer_type().const_int(1, false);
        let frames = crate::mapping::cleanup::frame_slice(&self.builder, descriptor.as_pointer_value(), 1, self.types)?;

        self.invoke_native_runtime(
            MirRuntimeReference::new(RuntimeAbiRole::OutgoingAdmission, self.unit.target().runtime_abi()),
            &[records.into(), frames.into(), outcome.into()],
        )?;

        Ok([records.into(), frames.into()])
    }

    pub(super) fn outgoing_capacity(&self, operation: MirOperationId) -> u32 {
        let kind = self
            .unit
            .operation(operation)
            .expect("outgoing operation belongs to the translated unit")
            .kind();

        if matches!(
            kind,
            bray_ir::MirOperationKind::AdmitOutgoing {
                owner: bray_ir::MirOutgoingOwner::FrameFactory(_),
                ..
            } | bray_ir::MirOperationKind::DischargeOutgoing {
                owner: bray_ir::MirOutgoingOwner::FrameFactory(_),
                ..
            }
        ) {
            return 1;
        }

        u32::try_from(self.outgoing_requirements(operation).len())
            .expect("outgoing requirement count must fit native ABI")
    }

    pub(super) fn translate_outgoing(
        &mut self,
        operation: MirOperationId,
        owner: &bray_ir::MirOutgoingOwner,
        runtime: MirRuntimeReference,
    ) -> Result<(), CodegenFailure> {
        let capacity = self.outgoing_capacity(operation);

        if capacity == 0 {
            return Ok(());
        }

        let frames = match owner {
            bray_ir::MirOutgoingOwner::FrameFactory(callee) => {
                let factory = super::support::pointer_value(self.operand(callee)?)
                    .expect("asynchronous callable values retain their immutable factory record");

                let descriptor =
                    crate::mapping::frame::factory_field(self.types.context(), &self.builder, factory, 1)?;

                crate::mapping::cleanup::frame_slice(&self.builder, descriptor, 1, self.types)?
            }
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

        // The task that ends a waiting owner has a record of its own.
        let records = self
            .pointer_integer_type()
            .const_int(u64::from(capacity) + waits.unwrap_or_default(), false);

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
