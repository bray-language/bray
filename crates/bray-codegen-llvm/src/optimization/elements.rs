//! Tells the optimization of sums which memory the elements of a slice or an array take up.

use bray_codegen::CodegenFailure;
use inkwell::builder::Builder;
use inkwell::intrinsics::Intrinsic;
use inkwell::module::Module;
use inkwell::values::{
    AnyValue, BasicValueEnum, CallSiteValue, InstructionOpcode, InstructionValue, IntValue, OperandBundle, PointerValue,
};

use crate::translation::llvm;

/// What LLVM calls the statement that memory exists.
const TAG: &str = "dereferenceable";

/// The memory of all elements of a slice or an array.
///
/// It exists and holds a value for each element whenever the program reaches the statement.
#[derive(Clone, Copy)]
pub(crate) struct Elements<'context> {
    pub(crate) start: PointerValue<'context>,
    pub(crate) bytes: IntValue<'context>,
}

impl<'context> Elements<'context> {
    /// States that the elements exist where the builder stands.
    pub(crate) fn state(self, module: &Module<'context>, builder: &Builder<'context>) -> Result<(), CodegenFailure> {
        let assume = Intrinsic::find("llvm.assume")
            .expect("LLVM supplies assume")
            .get_declaration(module, &[])
            .expect("assume is not overloaded");

        let holds = module.get_context().bool_type().const_all_ones();

        let bundle = OperandBundle::create(
            TAG,
            &[
                self.start.as_any_value_enum(),
                self.bytes.as_any_value_enum(),
            ],
        );

        llvm(builder.build_direct_call_with_operand_bundles(assume, &[holds.into()], &[bundle], ""))?;

        Ok(())
    }

    /// Returns the elements that an instruction states.
    pub(super) fn stated_by(instruction: InstructionValue<'context>) -> Option<Self> {
        if instruction.get_opcode() != InstructionOpcode::Call {
            return None;
        }

        let call = CallSiteValue::try_from(instruction).ok()?;
        let bundle = call.get_operand_bundles().find(|bundle| bundle.get_tag() == Ok(TAG))?;
        let mut arguments = bundle.get_args();

        match (arguments.next()?, arguments.next()?) {
            (BasicValueEnum::PointerValue(start), BasicValueEnum::IntValue(bytes)) => Some(Self { start, bytes }),
            unexpected => panic!("a statement about memory names its start and its size, found {unexpected:?}"),
        }
    }
}

/// Removes all statements about elements, which would only stand in the way of other optimizations.
pub(super) fn remove_statements(module: &Module<'_>) {
    let statements = module
        .get_functions()
        .flat_map(|function| function.get_basic_blocks())
        .flat_map(|block| block.get_instructions())
        .filter(|instruction| Elements::stated_by(*instruction).is_some())
        .collect::<Vec<_>>();

    for statement in statements {
        statement.erase_from_basic_block();
    }
}
