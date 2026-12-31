use bray_codegen::CodegenFailure;
use bray_ir::{MirBlockId, MirFrameStateId, MirRuntimeReference};
use bray_runtime_interface::RuntimeAbiRole;
use inkwell::basic_block::BasicBlock;
use inkwell::values::PointerValue;

use super::core::UnitTranslator;
use super::support::llvm;
use crate::translation::frame::ParkedReport;
use crate::translation::panic::build_failure_branch;

impl<'context> UnitTranslator<'context, '_, '_, '_> {
    /// Moves the reports that the body can still read after `resume` into records. Few frames wait with a report, so
    /// the others only test for one.
    pub(super) fn park_reports(&mut self, resume: MirFrameStateId) -> Result<(), CodegenFailure> {
        let layout = self.frame_layout.expect("only a frame suspends");

        let entry = self
            .unit
            .frame_descriptor()
            .and_then(|descriptor| descriptor.states().iter().find(|state| state.state() == resume))
            .expect("a frame resumes in one of its states")
            .entry();

        let word = self.pointer_integer_type();

        for parked in layout.parked_for(entry) {
            let report = self.storage(parked.storage)?;
            let context = self.types.context();
            let owned = crate::translation::panic::report_slot_has_ownership(context, &self.builder, report)?;
            let waiting = self.builder.get_insert_block().expect("a suspension has a block");
            let park = context.append_basic_block(self.function, "report.park");
            let parked_block = context.append_basic_block(self.function, "report.parked");

            build_failure_branch(context, &self.builder, owned, park, parked_block)?;
            self.builder.position_at_end(park);

            let frame = self.frame_context_pointer()?;

            let record = self
                .invoke_frame_runtime(RuntimeAbiRole::FrameReportParking, &[frame.into(), report.into()])?
                .expect("parking returns the number of a record");

            llvm(self.builder.build_unconditional_branch(parked_block))?;
            self.builder.position_at_end(parked_block);

            let number = llvm(self.builder.build_phi(word, "report.record"))?;

            number.add_incoming(&[(&word.const_zero(), waiting), (&record, park)]);

            let field = self.record_field(parked)?;

            llvm(self.builder.build_store(field, number.as_basic_value()))?;
        }

        Ok(())
    }

    /// Returns the block that takes the reports for `entry` out of their records and continues there.
    pub(super) fn return_reports(
        &mut self,
        entry: MirBlockId,
        block: BasicBlock<'context>,
    ) -> Result<BasicBlock<'context>, CodegenFailure> {
        let layout = self.frame_layout.expect("only a frame resumes");

        if layout.parked_for(entry).next().is_none() {
            return Ok(block);
        }

        let context = self.types.context();
        let first = context.append_basic_block(self.function, "frame.reports");

        self.builder.position_at_end(first);

        for parked in layout.parked_for(entry) {
            let report = self.storage(parked.storage)?;
            let field = self.record_field(parked)?;
            let word = self.pointer_integer_type();

            crate::translation::panic::clear_report_slot(context, &self.builder, report)?;

            let record = llvm(self.builder.build_load(word, field, "report.record"))?.into_int_value();

            let holds = llvm(self.builder.build_int_compare(
                inkwell::IntPredicate::NE,
                record,
                word.const_zero(),
                "report.waits",
            ))?;

            let take = context.append_basic_block(self.function, "report.return");
            let returned = context.append_basic_block(self.function, "report.returned");

            build_failure_branch(context, &self.builder, holds, take, returned)?;
            self.builder.position_at_end(take);

            let frame = self.frame_context_pointer()?;

            self.invoke_frame_runtime(
                RuntimeAbiRole::FrameReportReturn,
                &[frame.into(), record.into(), report.into()],
            )?;

            llvm(self.builder.build_unconditional_branch(returned))?;
            self.builder.position_at_end(returned);
        }

        llvm(self.builder.build_unconditional_branch(block))?;

        Ok(first)
    }

    fn record_field(&self, parked: &ParkedReport) -> Result<PointerValue<'context>, CodegenFailure> {
        let layout = self.frame_layout.expect("only a frame parks reports");
        let frame = self.frame_context_pointer()?;

        llvm(
            self.builder
                .build_struct_gep(layout.context_type(), frame, parked.field, "report.record.field"),
        )
    }

    fn invoke_frame_runtime(
        &self,
        role: RuntimeAbiRole,
        arguments: &[inkwell::values::BasicValueEnum<'context>],
    ) -> Result<Option<inkwell::values::BasicValueEnum<'context>>, CodegenFailure> {
        self.invoke_native_runtime(MirRuntimeReference::new(role, self.unit.target().runtime_abi()), arguments)
    }
}
