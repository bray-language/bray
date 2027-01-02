use super::super::core::UnitTranslator;
use super::super::support::{extract_value, int_value, llvm};
use bray_codegen::{CodegenFailure, CodegenTypeKind};
use bray_ir::{MirHelperReference, MirRunResultVariants};
use bray_runtime_abi::NativeFrameProgressKind;
use inkwell::IntPredicate;
use inkwell::values::{BasicValueEnum, PointerValue};

impl<'context, 'module, 'request, 'types> UnitTranslator<'context, 'module, 'request, 'types> {
    /// Runs the awaited frame, or leaves it to the dispatcher. The suspension that follows continues at once when the
    /// frame has completed.
    pub(super) fn compose_awaited_frame(
        &mut self,
        operation: bray_ir::MirOperationId,
        child: bray_ir::MirFrameReference,
        resume_state: bray_ir::MirFrameStateId,
        frame: &bray_ir::MirOperand,
        composition: bray_ir::MirFrameComposition,
    ) -> Result<Option<BasicValueEnum<'context>>, CodegenFailure> {
        let frame = self.inactive_frame(frame)?;

        let runtime = self.operation_runtime_helper(operation, MirHelperReference::ComposeAwaitedFrame(child))?;

        let state = self.types.context().i32_type().const_int(u64::from(resume_state.raw()), false);

        let address = match composition.completion() {
            Some(completion) => {
                let destination = self.storage(completion)?;

                llvm(
                    self.builder
                        .build_ptr_to_int(destination, self.pointer_integer_type(), "awaited.destination"),
                )?
            }
            None => self.pointer_integer_type().const_zero(),
        };

        let disposition = match composition {
            bray_ir::MirFrameComposition::Completion(_) => bray_runtime_abi::NativeFrameComposition::Completion,
            bray_ir::MirFrameComposition::Abandon => bray_runtime_abi::NativeFrameComposition::Abandon,
        };

        let disposition = self.types.context().i8_type().const_int(u64::from(disposition.code()), false);

        let parent = self.frame_context_pointer()?;
        let progress = self.frame_progress();

        let completed = self
            .invoke_native_runtime(
                runtime,
                &[
                    parent.into(),
                    frame.into(),
                    state.into(),
                    address.into(),
                    disposition.into(),
                    progress.into(),
                ],
            )?
            .and_then(int_value)
            .expect("awaiting a frame returns whether it has completed");

        self.awaited_completion = Some(completed);

        Ok(None)
    }

    pub(super) fn cleanup_inactive_frame(
        &mut self,
        frame: &bray_ir::MirOperand,
        runtime: bray_ir::MirRuntimeReference,
    ) -> Result<(), CodegenFailure> {
        let frame = self.inactive_frame(frame)?;

        // Inactive disposal obeys the same checked-call outcome contract as its
        // enclosing source or generated helper, including an incoming destination.
        let outcome = self.checked_call_panic_report_context()?;

        self.invoke_native_runtime(runtime, &[frame.into(), outcome.into()])?;

        self.set_pending_call_context(outcome)
    }

    /// Runs an inactive frame to its end on the calling thread. A failure to start is part of the outcome.
    pub(super) fn run_inactive_frame(
        &mut self,
        frame: &bray_ir::MirOperand,
        runtime: bray_ir::MirRuntimeReference,
    ) -> Result<(), CodegenFailure> {
        let frame = self.inactive_frame(frame)?;

        let outcome = self.checked_call_panic_report_context()?;

        let transfer = llvm(
            self.builder
                .build_ptr_to_int(frame, self.pointer_integer_type(), "inactive.transfer"),
        )?;

        let status = self
            .invoke_native_runtime(runtime, &[transfer.into(), outcome.into()])?
            .and_then(int_value)
            .expect("inactive frame execution returns its ownership transition status");

        let accepted = llvm(self.builder.build_int_compare(
            inkwell::IntPredicate::EQ,
            status,
            status.get_type().const_zero(),
            "inactive.accepted",
        ))?;

        let context = self.types.context();
        let rejected = context.append_basic_block(self.function, "inactive.rejected");
        let finished = context.append_basic_block(self.function, "inactive.finished");

        llvm(self.builder.build_conditional_branch(accepted, finished, rejected))?;
        self.builder.position_at_end(rejected);
        self.resolve_rejected_frame(frame, runtime.abi_version(), outcome)?;
        llvm(self.builder.build_unconditional_branch(finished))?;
        self.builder.position_at_end(finished);

        self.set_pending_call_context(outcome)
    }

    /// Resolves the inactive frame that a failed start left with its caller. Its failures join `outcome`.
    pub(in crate::translation::unit::effect) fn resolve_rejected_frame(
        &mut self,
        frame: PointerValue<'context>,
        abi: bray_runtime_interface::RuntimeAbiVersion,
        outcome: PointerValue<'context>,
    ) -> Result<(), CodegenFailure> {
        let cleanup = self.allocate_panic_report_context()?;

        for role in [
            bray_runtime_interface::RuntimeAbiRole::InactiveFrameBroadcast,
            bray_runtime_interface::RuntimeAbiRole::InactiveFrameResolution,
        ] {
            self.invoke_native_runtime(bray_ir::MirRuntimeReference::new(role, abi), &[frame.into(), cleanup.into()])?;

            crate::translation::panic::merge_pending_outcomes(
                self.module,
                self.types.context(),
                &self.builder,
                self.request.target(),
                abi,
                outcome,
                cleanup,
            )?;
        }

        Ok(())
    }

    pub(super) fn start_native_task(
        &mut self,
        allocation: bray_ir::MirRuntimeReference,
        start: bray_ir::MirRuntimeReference,
        frame: PointerValue<'context>,
    ) -> Result<inkwell::values::IntValue<'context>, CodegenFailure> {
        let allocated = self
            .invoke_native_runtime(allocation, &[])?
            .expect("task allocation returns its admitted identity or rejection");

        let status = extract_value(&self.builder, allocated, 0)?.into_int_value();
        let task = extract_value(&self.builder, allocated, 1)?.into_int_value();
        let context = self.checked_call_panic_report_context()?;
        let llvm_context = self.types.context();
        let starting = llvm_context.append_basic_block(self.function, "task.starting");
        let rejected = llvm_context.append_basic_block(self.function, "task.rejected");
        let failed = llvm_context.append_basic_block(self.function, "task.failed");
        let completed = llvm_context.append_basic_block(self.function, "task.admission.completed");

        let accepted = llvm(self.builder.build_int_compare(
            inkwell::IntPredicate::EQ,
            status,
            status.get_type().const_zero(),
            "task.allocated",
        ))?;

        llvm(self.builder.build_conditional_branch(accepted, starting, failed))?;

        self.builder.position_at_end(starting);

        let frame_transfer = llvm(self.builder.build_ptr_to_int(
            frame,
            self.pointer_integer_type(),
            "task.frame.transfer",
        ))?;

        let status = self
            .invoke_native_runtime(start, &[task.into(), frame_transfer.into(), context.into()])?
            .expect("task start returns its ownership transition status")
            .into_int_value();

        let accepted = llvm(self.builder.build_int_compare(
            inkwell::IntPredicate::EQ,
            status,
            status.get_type().const_zero(),
            "task.started",
        ))?;

        llvm(self.builder.build_conditional_branch(accepted, completed, rejected))?;

        self.builder.position_at_end(rejected);

        let destruction = bray_ir::MirRuntimeReference::new(
            bray_runtime_interface::RuntimeAbiRole::TaskDestruction,
            allocation.abi_version(),
        );

        let status = self
            .invoke_native_runtime(destruction, &[task.into()])?
            .expect("rejected start releases its unstarted task control");

        crate::translation::require_runtime_success(
            self.module,
            llvm_context,
            &self.builder,
            status,
            "task.rejection.retirement",
        )?;

        llvm(self.builder.build_unconditional_branch(failed))?;
        self.builder.position_at_end(failed);

        self.invoke_native_runtime(
            bray_ir::MirRuntimeReference::new(
                bray_runtime_interface::RuntimeAbiRole::TaskAdmissionFailure,
                allocation.abi_version(),
            ),
            &[context.into()],
        )?;

        llvm(self.builder.build_unconditional_branch(completed))?;
        self.builder.position_at_end(completed);
        self.set_pending_call_context(context)?;

        Ok(task)
    }

    pub(super) fn resolve_native_task(
        &mut self,
        runtime: bray_ir::MirRuntimeReference,
        task: inkwell::values::IntValue<'context>,
        result: bray_symbols::TypeId,
        variants: MirRunResultVariants,
    ) -> Result<BasicValueEnum<'context>, CodegenFailure> {
        let mapping = self
            .type_mapping(result)
            .and_then(|mapping| mapping.layout())
            .expect("checked MIR effect translation requires an established mapping or value");

        let storage = self.aligned_alloca(result, mapping.alignment().get(), "task.result")?;
        let layout = self.run_result_layout(result, variants)?;

        let status = self
            .invoke_native_runtime(
                runtime,
                &[
                    task.into(),
                    self.running_progress().into(),
                    storage.into(),
                    layout.into(),
                ],
            )?
            .expect("checked MIR effect translation requires an established mapping or value");

        crate::translation::require_runtime_success(
            self.module,
            self.types.context(),
            &self.builder,
            status,
            "task.resolve",
        )?;

        self.load_value(storage, result, "task.result.value")
    }

    fn run_result_layout(
        &mut self,
        result: bray_symbols::TypeId,
        selected: MirRunResultVariants,
    ) -> Result<PointerValue<'context>, CodegenFailure> {
        let mapping = self
            .type_mapping(result)
            .cloned()
            .expect("checked MIR effect translation requires an established mapping or value");

        let CodegenTypeKind::Union { tag, .. } = mapping.kind() else {
            panic!("checked MIR effect translation violated an established compiler contract");
        };

        let variant = |identity| {
            mapping
                .kind()
                .union_variant(identity)
                .cloned()
                .expect("run-result variants must be represented in the mapped union")
        };

        let completed = variant(selected.completed());
        let panicked = variant(selected.panicked());
        let cancelled = variant(selected.cancelled());

        let completed_field = completed
            .fields()
            .first()
            .expect("checked MIR effect translation requires an established mapping or value");

        let panicked_field = panicked
            .fields()
            .first()
            .expect("checked MIR effect translation requires an established mapping or value");

        let completed_layout = self
            .type_mapping(completed_field.ty())
            .and_then(|mapping| mapping.layout())
            .expect("checked MIR effect translation requires an established mapping or value");

        let tag = (*tag).expect("checked MIR effect translation requires an established mapping or value");

        let tag_size = self
            .type_mapping(tag)
            .and_then(|mapping| mapping.layout())
            .map(|layout| layout.size())
            .expect("checked MIR effect translation requires an established mapping or value");

        let layout_type = crate::native::run_result_layout_type(self.types.context(), self.request.target());

        let usize = crate::native::pointer_integer_type(self.types.context(), self.request.target());

        let usize_constant = |value| usize.const_int(value, false).into();

        let tag_constant = |value: &bray_symbols::IntegerConstant| {
            value
                .to_u64()
                .map(|value| self.types.context().i64_type().const_int(value, false).into())
                .expect("run-result discriminants must fit the native runtime layout")
        };

        let value = layout_type.const_named_struct(&[
            usize_constant(tag_size),
            tag_constant(
                completed
                    .tag()
                    .expect("checked MIR effect translation requires an established mapping or value"),
            ),
            usize_constant(completed_field.offset_bytes()),
            usize_constant(completed_layout.size()),
            tag_constant(
                panicked
                    .tag()
                    .expect("checked MIR effect translation requires an established mapping or value"),
            ),
            usize_constant(panicked_field.offset_bytes()),
            tag_constant(
                cancelled
                    .tag()
                    .expect("checked MIR effect translation requires an established mapping or value"),
            ),
        ]);

        let storage = self.allocate_temporary(layout_type, "task.result.layout")?;

        llvm(self.builder.build_store(storage, value))?;

        Ok(storage)
    }

    /// Returns the address of the frame that a future owns.
    pub(super) fn inactive_frame(
        &mut self,
        future: &bray_ir::MirOperand,
    ) -> Result<PointerValue<'context>, CodegenFailure> {
        let future_type = self.operand_type(future);
        let future = self.operand(future)?;

        let fields = self
            .type_mapping(future_type)
            .and_then(|mapping| match mapping.kind() {
                CodegenTypeKind::Aggregate(fields) if fields.len() == 2 => Some(fields.clone()),
                _ => None,
            })
            .expect("checked MIR effect translation requires an established mapping or value");

        let frame = self.layout_field_value(future, &fields, 0)?;

        Ok(frame.into_pointer_value())
    }

    /// Lets the owner of a new future take the `T` out of the `T?` that its frame completes with.
    fn take_present_completion(
        &mut self,
        future: BasicValueEnum<'context>,
        ty: bray_symbols::TypeId,
    ) -> Result<(), CodegenFailure> {
        let frame = self.aggregate_field_value(future, ty, 0)?.into_pointer_value();
        let context = self.types.context();

        let flag =
            crate::translation::frame::present_completion_flag(context, self.request.target(), &self.builder, frame)?;

        llvm(self.builder.build_store(flag, context.i8_type().const_int(1, false)))?;

        Ok(())
    }

    /// Takes how the last child of this frame ended. The runtime only has to say more about one that has not completed.
    pub(super) fn take_awaited_outcome(
        &mut self,
        runtime: bray_ir::MirRuntimeReference,
    ) -> Result<PointerValue<'context>, CodegenFailure> {
        let outcome = self.checked_call_panic_report_context()?;
        let context = self.types.context();
        let frame = self.frame_context_pointer()?;
        let header_type = crate::native::activation::header_type(context, self.request.target());
        let incoming = crate::native::activation::HEADER_INCOMING_FIELD;

        // How a frame ended starts with its kind.
        let kind_pointer = llvm(self.builder.build_struct_gep(header_type, frame, incoming, "awaited.kind"))?;
        let kind = llvm(self.builder.build_load(context.i32_type(), kind_pointer, "awaited.kind"))?.into_int_value();
        let completed = u64::from(NativeFrameProgressKind::COMPLETED.code());

        let failed = llvm(self.builder.build_int_compare(
            IntPredicate::NE,
            kind,
            context.i32_type().const_int(completed, false),
            "awaited.failed",
        ))?;

        let take = context.append_basic_block(self.function, "awaited.take");
        let finish = context.append_basic_block(self.function, "awaited.completed");
        let taken = context.append_basic_block(self.function, "awaited.taken");

        crate::translation::panic::build_failure_branch(context, &self.builder, failed, take, finish)?;

        self.builder.position_at_end(take);
        self.invoke_native_runtime(runtime, &[frame.into(), outcome.into()])?;
        llvm(self.builder.build_unconditional_branch(taken))?;

        // The outcome says already that the call has completed.
        self.builder.position_at_end(finish);
        llvm(self.builder.build_store(kind_pointer, context.i32_type().const_zero()))?;
        llvm(self.builder.build_unconditional_branch(taken))?;

        self.builder.position_at_end(taken);

        Ok(outcome)
    }

    pub(super) fn translate_frame_creation(
        &mut self,
        operation_id: bray_ir::MirOperationId,
        call: &bray_ir::MirCall,
    ) -> Result<Option<BasicValueEnum<'context>>, CodegenFailure> {
        // Every other call follows the admission of its frame.
        if call.is_cleanup() {
            self.claim_secured_frame(operation_id)?;
        }

        let future = self.translate_call(operation_id, call)?;

        if call.takes_present_completion() {
            let ty = self.operation_result_type(self.unit.operation(operation_id).expect("a call is an operation"));

            self.take_present_completion(future.expect("a call of an async function returns its future"), ty)?;
        }

        Ok(future)
    }
}
