use bray_compiler_known::ImplementationHook;
use bray_ir::{MirBinaryOperator, MirElementOperation, MirUnaryOperator};

/// Returns what a compiler-provided operation on the elements of arrays does.
pub(super) fn operation(hook: ImplementationHook) -> MirElementOperation {
    use ImplementationHook as Hook;
    use MirBinaryOperator as Operator;
    use MirElementOperation::{Binary, Unary};

    match hook {
        Hook::ElementsAdd => Binary(Operator::Add),
        Hook::ElementsSubtract => Binary(Operator::Subtract),
        Hook::ElementsMultiply => Binary(Operator::Multiply),
        Hook::ElementsDivide => Binary(Operator::Divide),
        Hook::ElementsNegate => Unary(MirUnaryOperator::Negate),
        Hook::ElementsAddOverflows => Binary(Operator::AddOverflows),
        Hook::ElementsSubtractOverflows => Binary(Operator::SubtractOverflows),
        Hook::ElementsMultiplyOverflows => Binary(Operator::MultiplyOverflows),
        Hook::ElementsBitAnd => Binary(Operator::BitwiseAnd),
        Hook::ElementsBitOr => Binary(Operator::BitwiseOr),
        Hook::ElementsBitXor => Binary(Operator::BitwiseXor),
        Hook::ElementsBitNot => Unary(MirUnaryOperator::BitwiseNot),
        Hook::ElementsShiftLeft => Binary(Operator::ShiftLeft),
        Hook::ElementsShiftRight => Binary(Operator::ShiftRight),
        Hook::ElementsEqual => Binary(Operator::Equal),
        Hook::ElementsLessThan => Binary(Operator::LessThan),
        Hook::ElementsLessThanOrEqual => Binary(Operator::LessThanOrEqual),
        Hook::ElementsMinimum => MirElementOperation::Minimum,
        Hook::ElementsMaximum => MirElementOperation::Maximum,
        Hook::ElementsSaturatingAdd => MirElementOperation::SaturatingAdd,
        Hook::ElementsSaturatingSubtract => MirElementOperation::SaturatingSubtract,
        Hook::ElementsSaturatingMultiply => MirElementOperation::SaturatingMultiply,
        Hook::ElementsSelect => MirElementOperation::Select,
        Hook::ElementsAny => MirElementOperation::Any,
        Hook::ElementsAll => MirElementOperation::All,
        Hook::ElementsBits => MirElementOperation::Bits,
        Hook::ElementsPermute => MirElementOperation::Permute,
        Hook::ElementsInterleaveLow => MirElementOperation::InterleaveLow,
        Hook::ElementsInterleaveHigh => MirElementOperation::InterleaveHigh,
        Hook::ElementsConvert => MirElementOperation::Convert,
        Hook::ElementsReinterpret => MirElementOperation::Reinterpret,
        Hook::ElementsSum => MirElementOperation::Sum,
        Hook::ElementsSumOverflows => MirElementOperation::SumOverflows,
        Hook::ElementsSmallest => MirElementOperation::Smallest,
        Hook::ElementsLargest => MirElementOperation::Largest,
        Hook::ElementsLoad => MirElementOperation::Load,
        Hook::ElementsSplat => MirElementOperation::Splat,
        _ => panic!("{hook:?} doesn't work on the elements of arrays"),
    }
}
