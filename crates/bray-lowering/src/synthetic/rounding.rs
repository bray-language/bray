use bray_compiler_known::{NumericRepresentationKind, RepresentationRole, RoundingRule, ScalarShape};
use bray_ir::{MirBinaryOperator, MirBlockId, MirNumericConversionKind, MirOperand, MirOperationKind};
use bray_symbols::{IntegerConstant, NumericTruncation, RealConstantBits, TypeId, real_power_of_two};

use crate::SyntheticLoweringError;
use crate::synthetic::scalar::{ScalarBody, truncate};

/// Builds the body of a conversion that rounds. A real number for an integer type lies between the limits of that type,
/// so its neighboring integers do too.
pub(super) fn lower(
    mut body: ScalarBody<'_>,
    entry: MirBlockId,
    (value, ty): (MirOperand, TypeId),
    result: TypeId,
    rule: RoundingRule,
    pointer_width: u16,
) -> Result<(), SyntheticLoweringError> {
    let role = |ty| {
        body.symbols
            .type_representation(body.values, ty)
            .expect("a rounding conversion has scalar types")
    };

    let roles = (role(ty), role(result));

    if roles.1.numeric_kind() == Some(NumericRepresentationKind::Integer) {
        return to_integer(body, entry, (value, ty, roles.0), result, rule);
    }

    let shape = |role| ScalarShape::for_role(role, pointer_width).expect("a rounding conversion has scalar types");

    // The machine rounds to the nearest value, and to the even one of two equally near values.
    let nearest = body.push(entry, truncate(value.clone()), result)?;

    if rule == RoundingRule::NearestEven || shape(roles.0).converts_losslessly_to(shape(roles.1)) {
        body.ret(entry, nearest);

        return Ok(());
    }

    let (greater, less) = compare(&mut body, entry, (value.clone(), ty), nearest.clone(), roles, pointer_width)?;

    let zero = if roles.0.numeric_kind() == Some(NumericRepresentationKind::Integer) {
        body.integer(ty, &IntegerConstant::from_u64(0))?
    } else {
        body.real(ty, zero(roles.0))?
    };

    let boolean = body.boolean()?;

    for (block, is_greater) in [(greater, true), (less, false)] {
        let positive = body.binary(block, MirBinaryOperator::GreaterThan, value.clone(), zero.clone(), boolean)?;
        let signs = [body.block()?, body.block()?];

        body.branch(block, positive, signs[0], signs[1]);

        for (block, is_positive) in [(signs[0], true), (signs[1], false)] {
            let is_farther = is_greater == is_positive;

            let is_selected = match rule {
                RoundingRule::NearestEven => unreachable!("the nearest value needs no step"),
                RoundingRule::TowardZero => !is_farther,
                RoundingRule::AwayFromZero => is_farther,
                RoundingRule::TowardNegativeInfinity => !is_greater,
                RoundingRule::TowardPositiveInfinity => is_greater,
            };

            let value = if is_selected {
                nearest.clone()
            } else {
                neighbor(&mut body, block, nearest.clone(), (result, roles.1), !is_farther)?
            };

            body.ret(block, value);
        }
    }

    Ok(())
}

/// Rounds a real number that lies between the limits of an integer type.
fn to_integer(
    mut body: ScalarBody<'_>,
    entry: MirBlockId,
    (value, ty, role): (MirOperand, TypeId, RepresentationRole),
    result: TypeId,
    rule: RoundingRule,
) -> Result<(), SyntheticLoweringError> {
    let integer = body.push(entry, truncate(value.clone()), result)?;

    if rule == RoundingRule::TowardZero {
        body.ret(entry, integer);

        return Ok(());
    }

    let boolean = body.boolean()?;

    // Both steps are exact, because a real number that is too large for a fraction is an integer.
    let whole = body.push(entry, truncate(integer.clone()), ty)?;
    let fraction = body.binary(entry, MirBinaryOperator::Subtract, value, whole, ty)?;

    let one = body.integer(result, &IntegerConstant::from_u64(1))?;

    // An odd integer moves on from the middle, an even one stays.
    let limit = if rule == RoundingRule::NearestEven {
        real_power_of_two(role, -1)
    } else {
        zero(role)
    };

    let is_odd = if rule == RoundingRule::NearestEven {
        let last = body.binary(entry, MirBinaryOperator::BitwiseAnd, integer.clone(), one.clone(), result)?;

        Some(body.binary(entry, MirBinaryOperator::Equal, last, one.clone(), boolean)?)
    } else {
        None
    };

    let mut block = entry;

    for (is_selected, limit, passes, step) in [
        (
            rule != RoundingRule::TowardPositiveInfinity,
            limit.negated(),
            MirBinaryOperator::LessThan,
            MirBinaryOperator::Subtract,
        ),
        (
            rule != RoundingRule::TowardNegativeInfinity,
            limit,
            MirBinaryOperator::GreaterThan,
            MirBinaryOperator::Add,
        ),
    ] {
        if !is_selected {
            continue;
        }

        let limit = body.real(ty, limit)?;

        let mut moves = body.binary(block, passes, fraction.clone(), limit.clone(), boolean)?;

        if let Some(is_odd) = &is_odd {
            let is_middle = body.binary(block, MirBinaryOperator::Equal, fraction.clone(), limit, boolean)?;
            let is_tie = body.binary(block, MirBinaryOperator::BitwiseAnd, is_middle, is_odd.clone(), boolean)?;

            moves = body.binary(block, MirBinaryOperator::BitwiseOr, moves, is_tie, boolean)?;
        }

        let moved = body.block()?;
        let stays = body.block()?;

        body.branch(block, moves, moved, stays);

        let next = body.binary(moved, step, integer.clone(), one.clone(), result)?;

        body.ret(moved, next);

        block = stays;
    }

    body.ret(block, integer);

    Ok(())
}

/// Compares the nearest real value of a number with that number. Returns the blocks where it is greater and where it is
/// less. The body returns it where both are equal, and where the number is NaN.
fn compare(
    body: &mut ScalarBody<'_>,
    entry: MirBlockId,
    (value, ty): (MirOperand, TypeId),
    nearest: MirOperand,
    (source, target): (RepresentationRole, RepresentationRole),
    pointer_width: u16,
) -> Result<(MirBlockId, MirBlockId), SyntheticLoweringError> {
    let boolean = body.boolean()?;

    let greater = body.block()?;
    let less = body.block()?;

    let mut block = entry;

    if let Some(NumericTruncation::RealToInteger { range, .. }) =
        NumericTruncation::for_roles(target, source, pointer_width)
    {
        // The nearest value of an integer near the limits can be one that the integer type can't hold.
        for (bound, is_inclusive, [including, excluding], outside) in [
            (
                range.maximum,
                range.maximum_inclusive,
                [
                    MirBinaryOperator::GreaterThan,
                    MirBinaryOperator::GreaterThanOrEqual,
                ],
                greater,
            ),
            (
                range.minimum,
                range.minimum_inclusive,
                [
                    MirBinaryOperator::LessThan,
                    MirBinaryOperator::LessThanOrEqual,
                ],
                less,
            ),
        ] {
            let bound = body.real(body.builder.operand_type(&nearest), bound)?;

            let operator = if is_inclusive {
                including
            } else {
                excluding
            };

            let passes = body.binary(block, operator, nearest.clone(), bound, boolean)?;
            let inside = body.block()?;

            body.branch(block, passes, outside, inside);

            block = inside;
        }
    }

    let exact = body.push(block, truncate(nearest.clone()), ty)?;

    for (operator, holds) in [
        (MirBinaryOperator::GreaterThan, greater),
        (MirBinaryOperator::LessThan, less),
    ] {
        let differs = body.binary(block, operator, exact.clone(), value.clone(), boolean)?;
        let next = body.block()?;

        body.branch(block, differs, holds, next);

        block = next;
    }

    body.ret(block, nearest);

    Ok((greater, less))
}

/// Returns the next value of a real type in the direction away from zero or toward zero. The bits of a real number
/// without its sign are in the order of the numbers.
fn neighbor(
    body: &mut ScalarBody<'_>,
    block: MirBlockId,
    value: MirOperand,
    (ty, role): (TypeId, RepresentationRole),
    is_away_from_zero: bool,
) -> Result<MirOperand, SyntheticLoweringError> {
    let (width, _) = role.real_format().expect("the target of a step is a real type");

    let bits_type = body.exact_integer(width, false)?;

    let reinterpret = |operand| MirOperationKind::NumericConversion {
        kind: MirNumericConversionKind::Reinterpret,
        operand,
        contract: None,
    };

    let bits = body.push(block, reinterpret(value), bits_type)?;
    let one = body.integer(bits_type, &IntegerConstant::from_u64(1))?;

    let step = if is_away_from_zero {
        MirBinaryOperator::Add
    } else {
        MirBinaryOperator::Subtract
    };

    let moved = body.binary(block, step, bits, one, bits_type)?;

    body.push(block, reinterpret(moved), ty)
}

fn zero(role: RepresentationRole) -> RealConstantBits {
    RealConstantBits::from_bits(role, 0).expect("every real type has a zero")
}
