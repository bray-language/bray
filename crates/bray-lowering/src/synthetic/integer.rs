use bray_bound_tree::{ConstructionInputId, ConstructionTarget};
use bray_compiler_known::{ImplementationHook, IntegerRepresentation};
use bray_ir::{
    MirAggregate, MirAggregateKind, MirBinaryOperator, MirBlockId, MirConstruction, MirConstructionInput,
    MirImmediateValue, MirOperand, MirOperationKind, MirUnaryOperator,
};
use bray_symbols::{IntegerConstant, NumericTruncation, TypeId, UnionPayloadFieldSymbolId, UnionVariantSymbolId};

use crate::SyntheticLoweringError;
use crate::overflow::{PassedLimit, integer_limits, is_below, passed_limit};
use crate::synthetic::scalar::{ScalarBody, truncate};

/// What an integer arithmetic policy gives where the operator has no result.
#[derive(Clone, Copy, Eq, PartialEq)]
enum Policy {
    Wrapping,
    Saturating,
    Checked,
}

fn operation(hook: ImplementationHook) -> (Policy, MirBinaryOperator) {
    use ImplementationHook as Hook;
    use MirBinaryOperator as Operator;

    match hook {
        Hook::IntegerWrappingAdd => (Policy::Wrapping, Operator::Add),
        Hook::IntegerWrappingSubtract => (Policy::Wrapping, Operator::Subtract),
        Hook::IntegerWrappingMultiply => (Policy::Wrapping, Operator::Multiply),
        Hook::IntegerSaturatingAdd => (Policy::Saturating, Operator::Add),
        Hook::IntegerSaturatingSubtract => (Policy::Saturating, Operator::Subtract),
        Hook::IntegerSaturatingMultiply => (Policy::Saturating, Operator::Multiply),
        Hook::IntegerCheckedAdd => (Policy::Checked, Operator::Add),
        Hook::IntegerCheckedSubtract => (Policy::Checked, Operator::Subtract),
        Hook::IntegerCheckedMultiply => (Policy::Checked, Operator::Multiply),
        Hook::IntegerCheckedDivide => (Policy::Checked, Operator::Divide),
        Hook::IntegerCheckedRemainder => (Policy::Checked, Operator::Remainder),
        Hook::IntegerCheckedShiftLeft => (Policy::Checked, Operator::ShiftLeft),
        Hook::IntegerCheckedShiftRight => (Policy::Checked, Operator::ShiftRight),
        _ => panic!("{hook:?} isn't an integer arithmetic policy"),
    }
}

/// Whether an integer method is one operation of the machine: it wraps, or it counts, rotates or reverses bits.
pub(crate) const fn is_single_operation(hook: ImplementationHook) -> bool {
    hook.is_integer_bit_operation()
        || matches!(
            hook,
            ImplementationHook::IntegerWrappingAdd
                | ImplementationHook::IntegerWrappingSubtract
                | ImplementationHook::IntegerWrappingMultiply
        )
}

/// Returns the machine operation of the integers `inputs` that an integer method is.
pub(crate) fn single_operation(hook: ImplementationHook, inputs: Vec<MirOperand>) -> MirOperationKind {
    use ImplementationHook as Hook;

    let mut inputs = inputs.into_iter();
    let mut input = || inputs.next().expect("an integer operation has its declared inputs");

    let operation = match hook {
        Hook::IntegerCountOnes => MirOperationKind::Unary {
            operator: MirUnaryOperator::CountOnes,
            operand: input(),
        },
        Hook::IntegerCountLeadingZeros => MirOperationKind::Unary {
            operator: MirUnaryOperator::CountLeadingZeros,
            operand: input(),
        },
        Hook::IntegerCountTrailingZeros => MirOperationKind::Unary {
            operator: MirUnaryOperator::CountTrailingZeros,
            operand: input(),
        },
        Hook::IntegerReverseBytes => MirOperationKind::Unary {
            operator: MirUnaryOperator::ReverseBytes,
            operand: input(),
        },
        Hook::IntegerRotateLeft => MirOperationKind::Binary {
            operator: MirBinaryOperator::RotateLeft,
            left: input(),
            right: input(),
        },
        Hook::IntegerRotateRight => MirOperationKind::Binary {
            operator: MirBinaryOperator::RotateRight,
            left: input(),
            right: input(),
        },
        _ => {
            let (policy, operator) = operation(hook);

            assert!(policy == Policy::Wrapping, "{hook:?} is one operation");

            MirOperationKind::Binary { operator, left: input(), right: input() }
        }
    };

    assert!(inputs.next().is_none(), "{hook:?} uses every input");

    operation
}

/// Builds the body of an integer policy for one integer type: an arithmetic policy or a checked conversion. The machine
/// operators wrap, so the body tests the operator's requirement first and runs the operator only where it has a result,
/// or where the policy wraps.
pub(super) struct IntegerPolicy<'build> {
    pub(super) body: ScalarBody<'build>,
    /// The type of every operand.
    pub(super) ty: TypeId,
    /// The type of the result: the operand type, a nullable of it for a checked policy, or the `Result` of a
    /// conversion.
    pub(super) result: TypeId,
    pub(super) representation: IntegerRepresentation,
    pub(super) pointer_width: u16,
}

impl IntegerPolicy<'_> {
    pub(super) fn lower(
        mut self,
        hook: ImplementationHook,
        entry: MirBlockId,
        left: MirOperand,
        right: MirOperand,
    ) -> Result<(), SyntheticLoweringError> {
        let (policy, operator) = operation(hook);

        let boolean = self.body.boolean()?;

        let fails = match operator {
            MirBinaryOperator::Add | MirBinaryOperator::Subtract | MirBinaryOperator::Multiply => {
                let overflow = operator.overflow().expect("a sum, a difference and a product can overflow");
                let overflows = self.body.binary(entry, overflow, left.clone(), right.clone(), boolean)?;

                if policy == Policy::Saturating {
                    return self.saturate(entry, operator, (left, right), overflows);
                }

                overflows
            }
            MirBinaryOperator::Divide | MirBinaryOperator::Remainder => {
                let zero = self.body.integer(self.ty, &IntegerConstant::from_u64(0))?;

                let by_zero = self
                    .body
                    .binary(entry, MirBinaryOperator::Equal, right.clone(), zero, boolean)?;

                if self.signed() {
                    // The result of the minimum divided by -1 is one past the maximum.
                    let minimum = self.body.integer(self.ty, &integer_limits(self.shape()).0)?;
                    let negative_one = self.body.integer(self.ty, &IntegerConstant::from_u64(1).negated())?;

                    let at_minimum =
                        self.body
                            .binary(entry, MirBinaryOperator::Equal, left.clone(), minimum, boolean)?;

                    let by_negative_one =
                        self.body
                            .binary(entry, MirBinaryOperator::Equal, right.clone(), negative_one, boolean)?;

                    let overflows =
                        self.body
                            .binary(entry, MirBinaryOperator::BitwiseAnd, at_minimum, by_negative_one, boolean)?;

                    self.body
                        .binary(entry, MirBinaryOperator::BitwiseOr, by_zero, overflows, boolean)?
                } else {
                    by_zero
                }
            }
            MirBinaryOperator::ShiftLeft | MirBinaryOperator::ShiftRight => {
                let width = self
                    .body
                    .integer(self.ty, &IntegerConstant::from_u64(u64::from(self.shape().0)))?;

                let too_far =
                    self.body
                        .binary(entry, MirBinaryOperator::GreaterThanOrEqual, right.clone(), width, boolean)?;

                if self.signed() {
                    let zero = self.body.integer(self.ty, &IntegerConstant::from_u64(0))?;

                    let negative =
                        self.body
                            .binary(entry, MirBinaryOperator::LessThan, right.clone(), zero, boolean)?;

                    self.body
                        .binary(entry, MirBinaryOperator::BitwiseOr, negative, too_far, boolean)?
                } else {
                    too_far
                }
            }
            _ => panic!("integer arithmetic policy has an integer operator, actual: {operator:?}"),
        };

        let absent = self.body.block()?;
        let present = self.body.block()?;

        self.body.branch(entry, fails, absent, present);

        let none = MirOperand::Immediate {
            value: MirImmediateValue::NullableAbsent,
            ty: self.result,
        };

        self.body.ret(absent, none);

        let value = self.body.binary(present, operator, left, right, self.ty)?;

        let value = self.body.push(
            present,
            MirOperationKind::Aggregate(MirAggregate::new(MirAggregateKind::NullablePresent, [value])),
            self.result,
        )?;

        self.body.ret(present, value);

        Ok(())
    }

    /// Converts the operand to an integer type, or gives `ConversionError.OutOfRange` when its value doesn't fit.
    pub(super) fn convert(
        mut self,
        entry: MirBlockId,
        value: MirOperand,
        (target, target_representation): (TypeId, IntegerRepresentation),
    ) -> Result<(), SyntheticLoweringError> {
        let ([_, error], result) = self
            .body
            .symbols
            .result_payloads(self.body.values, self.result)
            .expect("a checked conversion returns a Result");

        let out_of_range = self
            .body
            .symbols
            .conversion_out_of_range()
            .expect("a checked conversion has the ConversionError representation");

        let shapes = (self.shape(), target_representation.shape(self.pointer_width));

        let (below, above) = self.outside(entry, value.clone(), shapes)?;

        let boolean = self.body.boolean()?;
        let outside = self.body.binary(entry, MirBinaryOperator::BitwiseOr, below, above, boolean)?;

        let failed = self.body.block()?;
        let fits = self.body.block()?;

        self.body.branch(entry, outside, failed, fits);

        let reason = self.body.push(
            failed,
            MirOperationKind::Construct(MirConstruction::new(ConstructionTarget::UnionVariant(out_of_range), [])),
            error,
        )?;

        let failure = self.variant(failed, (result.error_variant(), result.error_field()), reason)?;

        self.body.ret(failed, failure);

        let converted = self.body.push(fits, truncate(value), target)?;
        let success = self.variant(fits, (result.success_variant(), result.success_field()), converted)?;

        self.body.ret(fits, success);

        Ok(())
    }

    /// Converts the operand to the integer type of the result, or gives the nearest limit of that type when the value
    /// doesn't fit. The representation is the one of the result.
    pub(super) fn convert_saturating(
        mut self,
        entry: MirBlockId,
        value: MirOperand,
        conversion: NumericTruncation,
    ) -> Result<(), SyntheticLoweringError> {
        let (below, above) = match conversion {
            NumericTruncation::Integer { source, .. } => {
                let shapes = (source.shape(self.pointer_width), self.shape());

                self.outside(entry, value.clone(), shapes)?
            }
            NumericTruncation::RealToInteger { range, .. } => {
                let boolean = self.body.boolean()?;
                let minimum = self.body.real(self.ty, range.minimum)?;
                let maximum = self.body.real(self.ty, range.maximum)?;

                // An inclusive bound belongs to the values that fit.
                let below = if range.minimum_inclusive {
                    MirBinaryOperator::LessThan
                } else {
                    MirBinaryOperator::LessThanOrEqual
                };

                let above = if range.maximum_inclusive {
                    MirBinaryOperator::GreaterThan
                } else {
                    MirBinaryOperator::GreaterThanOrEqual
                };

                let below = self.body.binary(entry, below, value.clone(), minimum, boolean)?;

                let above = self.body.binary(entry, above, value.clone(), maximum, boolean)?;

                (below, above)
            }
            NumericTruncation::Lossless => panic!("a saturating conversion has an integer target"),
        };

        let (minimum, maximum) = integer_limits(self.shape());

        let minimum = self.body.integer(self.result, &minimum)?;
        let maximum = self.body.integer(self.result, &maximum)?;

        let to_minimum = self.body.block()?;
        let not_below = self.body.block()?;
        let to_maximum = self.body.block()?;
        let fits = self.body.block()?;

        self.body.branch(entry, below, to_minimum, not_below);
        self.body.branch(not_below, above, to_maximum, fits);

        self.body.ret(to_minimum, minimum);
        self.body.ret(to_maximum, maximum);

        let converted = self.body.push(fits, truncate(value), self.result)?;

        self.body.ret(fits, converted);

        Ok(())
    }

    /// Returns whether an integer is below the minimum and whether it is above the maximum of the target type.
    fn outside(
        &mut self,
        block: MirBlockId,
        value: MirOperand,
        (source, target): ((u16, bool), (u16, bool)),
    ) -> Result<(MirOperand, MirOperand), SyntheticLoweringError> {
        // Every value of both types fits one bit wider than the wider type, signed.
        let wide_bits = source.0.max(target.0) + 1;

        let wide = self.body.exact_integer(wide_bits, true)?;

        let exact = self.body.push(block, truncate(value), wide)?;

        let boolean = self.body.boolean()?;

        let (minimum, maximum) = integer_limits(target);

        let minimum = self.body.integer(wide, &minimum)?;
        let maximum = self.body.integer(wide, &maximum)?;

        let below = self
            .body
            .binary(block, MirBinaryOperator::LessThan, exact.clone(), minimum, boolean)?;

        let above = self
            .body
            .binary(block, MirBinaryOperator::GreaterThan, exact, maximum, boolean)?;

        Ok((below, above))
    }

    /// Constructs a `Result` variant with its one payload.
    fn variant(
        &mut self,
        block: MirBlockId,
        (variant, field): (UnionVariantSymbolId, UnionPayloadFieldSymbolId),
        payload: MirOperand,
    ) -> Result<MirOperand, SyntheticLoweringError> {
        self.body.push(
            block,
            MirOperationKind::Construct(MirConstruction::new(
                ConstructionTarget::UnionVariant(variant),
                [MirConstructionInput::new(
                    ConstructionInputId::UnionPayloadField(field),
                    0,
                    payload,
                )],
            )),
            self.result,
        )
    }

    /// Returns the operator's result, or where it is outside the operand type the limit that it passes.
    fn saturate(
        mut self,
        entry: MirBlockId,
        operator: MirBinaryOperator,
        (left, right): (MirOperand, MirOperand),
        overflows: MirOperand,
    ) -> Result<(), SyntheticLoweringError> {
        let outside = self.body.block()?;
        let fits = self.body.block()?;

        self.body.branch(entry, overflows, outside, fits);

        let (minimum, maximum) = integer_limits(self.shape());

        let minimum = self.body.integer(self.ty, &minimum)?;
        let maximum = self.body.integer(self.ty, &maximum)?;

        match passed_limit(operator, self.signed()) {
            PassedLimit::Minimum => self.body.ret(outside, minimum),
            PassedLimit::Maximum => self.body.ret(outside, maximum),
            PassedLimit::BySign(sign) => {
                let boolean = self.body.boolean()?;
                let zero = self.body.integer(self.ty, &IntegerConstant::from_u64(0))?;

                let below = is_below(
                    sign,
                    (left.clone(), right.clone()),
                    (self.ty, boolean),
                    zero,
                    |operator, left, right, ty| self.body.binary(outside, operator, left, right, ty),
                )?;

                let to_minimum = self.body.block()?;
                let to_maximum = self.body.block()?;

                self.body.branch(outside, below, to_minimum, to_maximum);
                self.body.ret(to_minimum, minimum);
                self.body.ret(to_maximum, maximum);
            }
        }

        let value = self.body.binary(fits, operator, left, right, self.ty)?;

        self.body.ret(fits, value);

        Ok(())
    }

    /// The bit count of the operand type, and whether it is signed.
    const fn shape(&self) -> (u16, bool) {
        self.representation.shape(self.pointer_width)
    }

    const fn signed(&self) -> bool {
        self.shape().1
    }
}
