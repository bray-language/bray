use bray_bound_tree::BoundOperator;
use bray_compiler_known::{IntegerRepresentation, RepresentationRole, RoundingRule};
use bray_symbols::{ConstantValueKind, IntegerConstant, IntegerSign, NumericDomain, RealConstantBits};
use rustc_apfloat::ieee::{Double, Half, Quad, Single};
use rustc_apfloat::{Float, FloatConvert, Round, Status};

use super::integer::to_big_integer;
use super::operation::ConstantOperationError;

pub(super) fn fold_real_binary(
    operator: BoundOperator,
    left: RealConstantBits,
    right: RealConstantBits,
) -> Result<ConstantValueKind, ConstantOperationError> {
    match (left, right) {
        (RealConstantBits::Binary16(left), RealConstantBits::Binary16(right)) => {
            fold_float::<Half>(operator, u128::from(left), u128::from(right), |bits| {
                encode_real(RepresentationRole::ScalarR16, bits)
            })
        }
        (RealConstantBits::Binary32(left), RealConstantBits::Binary32(right)) => {
            fold_float::<Single>(operator, u128::from(left), u128::from(right), |bits| {
                encode_real(RepresentationRole::ScalarR32, bits)
            })
        }
        (RealConstantBits::Binary64(left), RealConstantBits::Binary64(right)) => {
            fold_float::<Double>(operator, u128::from(left), u128::from(right), |bits| {
                encode_real(RepresentationRole::ScalarR64, bits)
            })
        }
        (RealConstantBits::Binary128(left), RealConstantBits::Binary128(right)) => {
            fold_float::<Quad>(operator, u128::from_be_bytes(left), u128::from_be_bytes(right), |bits| {
                encode_real(RepresentationRole::ScalarR128, bits)
            })
        }
        _ => Err(ConstantOperationError::Invalid),
    }
}

pub(super) fn fold_complex_binary(
    operator: BoundOperator,
    left_real: RealConstantBits,
    left_imaginary: RealConstantBits,
    right_real: RealConstantBits,
    right_imaginary: RealConstantBits,
) -> Result<ConstantValueKind, ConstantOperationError> {
    match operator {
        BoundOperator::Add | BoundOperator::Subtract => {
            let real = arithmetic(operator, left_real, right_real)?;
            let imaginary = arithmetic(operator, left_imaginary, right_imaginary)?;

            Ok(ConstantValueKind::Complex { real, imaginary })
        }
        BoundOperator::Multiply | BoundOperator::Divide | BoundOperator::Exponentiate => {
            let (format, role) = complex_format(left_real);

            let operation = match operator {
                BoundOperator::Multiply => bray_numeric::multiply,
                BoundOperator::Divide => bray_numeric::divide,
                BoundOperator::Exponentiate => bray_numeric::complex_power,
                _ => unreachable!("complex helper operator is established above"),
            };

            let left = [left_real.to_bits(), left_imaginary.to_bits()];
            let right = [right_real.to_bits(), right_imaginary.to_bits()];

            let [real, imaginary] = operation(format, left, right);

            Ok(ConstantValueKind::Complex {
                real: encode_real(role, real)?,
                imaginary: encode_real(role, imaginary)?,
            })
        }
        BoundOperator::Equal | BoundOperator::NotEqual => {
            let equal = compare(BoundOperator::Equal, left_real, right_real)?
                && compare(BoundOperator::Equal, left_imaginary, right_imaginary)?;

            Ok(ConstantValueKind::Boolean(if operator == BoundOperator::Equal {
                equal
            } else {
                !equal
            }))
        }
        _ => Err(ConstantOperationError::Invalid),
    }
}

fn complex_format(bits: RealConstantBits) -> (bray_numeric::BinaryFormat, RepresentationRole) {
    use bray_numeric::BinaryFormat;

    match bits {
        RealConstantBits::Binary16(_) => (BinaryFormat::Binary16, RepresentationRole::ScalarR16),
        RealConstantBits::Binary32(_) => (BinaryFormat::Binary32, RepresentationRole::ScalarR32),
        RealConstantBits::Binary64(_) => (BinaryFormat::Binary64, RepresentationRole::ScalarR64),
        RealConstantBits::Binary128(_) => (BinaryFormat::Binary128, RepresentationRole::ScalarR128),
    }
}

fn arithmetic(
    operator: BoundOperator,
    left: RealConstantBits,
    right: RealConstantBits,
) -> Result<RealConstantBits, ConstantOperationError> {
    let ConstantValueKind::Real(result) = fold_real_binary(operator, left, right)? else {
        return Err(ConstantOperationError::Invalid);
    };

    Ok(result)
}

fn compare(
    operator: BoundOperator,
    left: RealConstantBits,
    right: RealConstantBits,
) -> Result<bool, ConstantOperationError> {
    let ConstantValueKind::Boolean(result) = fold_real_binary(operator, left, right)? else {
        return Err(ConstantOperationError::Invalid);
    };

    Ok(result)
}

/// Whether a numeric policy with this domain accepts a value.
pub(super) fn in_domain(value: &ConstantValueKind, domain: NumericDomain) -> bool {
    let holds = |operator, bound: Option<RealConstantBits>| {
        let ConstantValueKind::Real(value) = value else {
            panic!("a domain of real numbers has a real source, actual: {value:?}");
        };

        compare(operator, *value, bound.unwrap_or(*value)).expect("real numbers of one format compare")
    };

    match domain {
        NumericDomain::All => true,
        // Only NaN isn't equal to itself.
        NumericDomain::NotNan => holds(BoundOperator::Equal, None),
        NumericDomain::Range(range) => {
            let above = if range.minimum_inclusive {
                BoundOperator::GreaterEqual
            } else {
                BoundOperator::Greater
            };

            let below = if range.maximum_inclusive {
                BoundOperator::LessEqual
            } else {
                BoundOperator::Less
            };

            holds(above, Some(range.minimum)) && holds(below, Some(range.maximum))
        }
    }
}

fn fold_float<F>(
    operator: BoundOperator,
    left: u128,
    right: u128,
    encode: impl FnOnce(u128) -> Result<RealConstantBits, ConstantOperationError>,
) -> Result<ConstantValueKind, ConstantOperationError>
where
    F: Float,
{
    let left = F::from_bits(left);
    let right = F::from_bits(right);

    let value = match operator {
        BoundOperator::Add => (left + right).value,
        BoundOperator::Subtract => (left - right).value,
        BoundOperator::Multiply => (left * right).value,
        BoundOperator::Exponentiate => {
            let format = match F::BITS {
                16 => bray_numeric::BinaryFormat::Binary16,
                32 => bray_numeric::BinaryFormat::Binary32,
                64 => bray_numeric::BinaryFormat::Binary64,
                128 => bray_numeric::BinaryFormat::Binary128,
                _ => unreachable!("constant real arithmetic uses an IEEE binary format"),
            };

            return encode(bray_numeric::real_power(format, left.to_bits(), right.to_bits()))
                .map(ConstantValueKind::Real);
        }
        BoundOperator::Divide | BoundOperator::Remainder if right.is_zero() => {
            return Err(ConstantOperationError::DivisionByZero);
        }
        BoundOperator::Divide => (left / right).value,
        BoundOperator::Remainder => (left % right).value,
        BoundOperator::Equal => return Ok(ConstantValueKind::Boolean(left == right)),
        BoundOperator::NotEqual => return Ok(ConstantValueKind::Boolean(left != right)),
        BoundOperator::Less => return Ok(ConstantValueKind::Boolean(left < right)),
        BoundOperator::LessEqual => return Ok(ConstantValueKind::Boolean(left <= right)),
        BoundOperator::Greater => return Ok(ConstantValueKind::Boolean(left > right)),
        BoundOperator::GreaterEqual => return Ok(ConstantValueKind::Boolean(left >= right)),
        _ => return Err(ConstantOperationError::Invalid),
    };

    encode(value.to_bits()).map(ConstantValueKind::Real)
}

/// Converts a real number to a type that holds its exact value.
pub(super) fn convert_real(
    value: RealConstantBits,
    target: RepresentationRole,
) -> Result<RealConstantBits, ConstantOperationError> {
    let (converted, exact) = narrow(widen(value), target, Round::NearestTiesToEven)?;

    if exact {
        Ok(converted)
    } else {
        Err(ConstantOperationError::NotRepresentable)
    }
}

/// Converts a real number to the neighboring value of another real type that the rule selects.
pub(super) fn round_real(value: RealConstantBits, target: RepresentationRole, rule: RoundingRule) -> RealConstantBits {
    let value = widen(value);

    narrow(value, target, rounding(rule, value.is_negative()))
        .expect("checked rounding has a real target")
        .0
}

/// Returns the exact value in the widest format.
fn widen(value: RealConstantBits) -> Quad {
    fn convert<F: Float + FloatConvert<Quad>>(bits: u128) -> Quad {
        F::from_bits(bits).convert(&mut false).value
    }

    match value {
        RealConstantBits::Binary16(_) => convert::<Half>(value.to_bits()),
        RealConstantBits::Binary32(_) => convert::<Single>(value.to_bits()),
        RealConstantBits::Binary64(_) => convert::<Double>(value.to_bits()),
        RealConstantBits::Binary128(_) => Quad::from_bits(value.to_bits()),
    }
}

/// Converts from the widest format, and tells whether the result has the same value.
fn narrow(
    value: Quad,
    target: RepresentationRole,
    round: Round,
) -> Result<(RealConstantBits, bool), ConstantOperationError> {
    fn convert<F: Float>(value: Quad, round: Round) -> (u128, bool)
    where
        Quad: FloatConvert<F>,
    {
        let mut loses_information = false;
        let converted: F = value.convert_r(round, &mut loses_information).value;

        (converted.to_bits(), !loses_information)
    }

    let (bits, exact) = match target {
        RepresentationRole::ScalarR16 => convert::<Half>(value, round),
        RepresentationRole::ScalarR32 => convert::<Single>(value, round),
        RepresentationRole::ScalarR64 => convert::<Double>(value, round),
        RepresentationRole::ScalarR128 => (value.to_bits(), true),
        _ => return Err(ConstantOperationError::Invalid),
    };

    Ok((encode_real(target, bits)?, exact))
}

/// Converts an integer to a real type that holds its exact value.
pub(crate) fn integer_to_real(
    value: &IntegerConstant,
    target: RepresentationRole,
) -> Result<RealConstantBits, ConstantOperationError> {
    let (converted, status) = real_from_integer(value, target, Round::NearestTiesToEven)?;

    if status == Status::OK {
        Ok(converted)
    } else {
        Err(ConstantOperationError::NotRepresentable)
    }
}

/// Converts an integer to the neighboring value of a real type that the rule selects.
pub(super) fn round_integer(
    value: &IntegerConstant,
    target: RepresentationRole,
    rule: RoundingRule,
) -> RealConstantBits {
    let negative = value.sign() == IntegerSign::Negative;

    real_from_integer(value, target, rounding(rule, negative))
        .expect("checked rounding converts an integer to a real type")
        .0
}

fn real_from_integer(
    value: &IntegerConstant,
    target: RepresentationRole,
    round: Round,
) -> Result<(RealConstantBits, Status), ConstantOperationError> {
    let value = to_big_integer(value);

    let (bits, status) = match target {
        RepresentationRole::ScalarR16 => float_from_integer::<Half>(value, round),
        RepresentationRole::ScalarR32 => float_from_integer::<Single>(value, round),
        RepresentationRole::ScalarR64 => float_from_integer::<Double>(value, round),
        RepresentationRole::ScalarR128 => float_from_integer::<Quad>(value, round),
        _ => return Err(ConstantOperationError::Invalid),
    }?;

    Ok((encode_real(target, bits)?, status))
}

fn float_from_integer<F: Float>(
    value: num_bigint::BigInt,
    round: Round,
) -> Result<(u128, Status), ConstantOperationError> {
    let converted = if value.sign() == num_bigint::Sign::Minus {
        let value = i128::try_from(value).map_err(|_| ConstantOperationError::NotRepresentable)?;

        F::from_i128_r(value, round)
    } else {
        let value = u128::try_from(value).map_err(|_| ConstantOperationError::NotRepresentable)?;

        F::from_u128_r(value, round)
    };

    Ok((converted.value.to_bits(), converted.status))
}

pub(super) fn truncate_real(
    value: RealConstantBits,
    target: IntegerRepresentation,
    pointer_width: std::num::NonZeroU16,
) -> Result<ConstantValueKind, ConstantOperationError> {
    let (status, integer) = integer_from_real(value, target, pointer_width, Round::TowardZero);

    if status.contains(Status::INVALID_OP) {
        return Err(ConstantOperationError::NotRepresentable);
    }

    Ok(integer)
}

/// Converts a real number other than NaN toward zero, or returns the nearest limit of the integer type.
pub(super) fn saturate_real(
    value: RealConstantBits,
    target: IntegerRepresentation,
    pointer_width: std::num::NonZeroU16,
) -> ConstantValueKind {
    integer_from_real(value, target, pointer_width, Round::TowardZero).1
}

/// Converts a real number between the limits of an integer type to the neighboring integer that the rule selects.
pub(super) fn round_to_integer(
    value: RealConstantBits,
    target: IntegerRepresentation,
    pointer_width: std::num::NonZeroU16,
    rule: RoundingRule,
) -> ConstantValueKind {
    let round = rounding(rule, widen(value).is_negative());

    let (status, integer) = integer_from_real(value, target, pointer_width, round);

    assert!(
        !status.contains(Status::INVALID_OP),
        "checked rounding requirement establishes that the integer type holds the result"
    );

    integer
}

/// Converts a real number to an integer. The status is invalid when the integer type can't hold the result, which is
/// then the nearest limit of the type.
fn integer_from_real(
    value: RealConstantBits,
    target: IntegerRepresentation,
    pointer_width: std::num::NonZeroU16,
    round: Round,
) -> (Status, ConstantValueKind) {
    let (width, signed) = target.shape(pointer_width.get());

    let value = widen(value);

    let (status, integer) = if signed {
        let converted = value.to_i128_r(usize::from(width), round, &mut false);

        (converted.status, num_bigint::BigInt::from(converted.value))
    } else {
        let converted = value.to_u128_r(usize::from(width), round, &mut false);

        (converted.status, num_bigint::BigInt::from(converted.value))
    };

    (status, ConstantValueKind::Integer(super::integer::from_big_integer(integer)))
}

/// Returns the direction of a rule for a number of the given sign.
const fn rounding(rule: RoundingRule, negative: bool) -> Round {
    match rule {
        RoundingRule::NearestEven => Round::NearestTiesToEven,
        RoundingRule::TowardZero => Round::TowardZero,
        RoundingRule::TowardNegativeInfinity => Round::TowardNegative,
        RoundingRule::TowardPositiveInfinity => Round::TowardPositive,
        RoundingRule::AwayFromZero if negative => Round::TowardNegative,
        RoundingRule::AwayFromZero => Round::TowardPositive,
    }
}

fn encode_real(role: RepresentationRole, bits: u128) -> Result<RealConstantBits, ConstantOperationError> {
    RealConstantBits::from_bits(role, bits).ok_or(ConstantOperationError::Invalid)
}

#[cfg(test)]
mod tests {
    use bray_bound_tree::BoundOperator;
    use bray_compiler_known::RepresentationRole;
    use bray_symbols::{ConstantValueKind, IntegerConstant, IntegerSign, RealConstantBits};

    use super::{convert_real, fold_complex_binary, fold_real_binary, integer_to_real};
    use crate::constant::operation::ConstantOperationError;

    #[test]
    fn real_arithmetic_uses_the_selected_ieee_format() {
        let left = RealConstantBits::Binary32(0x3fc0_0000);
        let right = RealConstantBits::Binary32(0x4010_0000);

        let result = fold_real_binary(BoundOperator::Add, left, right);

        assert_eq!(result, Ok(ConstantValueKind::Real(RealConstantBits::Binary32(0x4070_0000))));
    }

    #[test]
    fn complex_multiplication_uses_selected_component_arithmetic() {
        let one = RealConstantBits::Binary32(0x3f80_0000);
        let two = RealConstantBits::Binary32(0x4000_0000);
        let three = RealConstantBits::Binary32(0x4040_0000);
        let four = RealConstantBits::Binary32(0x4080_0000);

        let result = fold_complex_binary(BoundOperator::Multiply, one, two, three, four);

        assert_eq!(
            result,
            Ok(ConstantValueKind::Complex {
                real: RealConstantBits::Binary32(0xc0a0_0000),
                imaginary: RealConstantBits::Binary32(0x4120_0000),
            })
        );
    }

    #[test]
    fn real_division_rejects_zero_and_complex_division_produces_infinity() {
        let zero = RealConstantBits::Binary32(0);
        let one = RealConstantBits::Binary32(0x3f80_0000);

        let real = fold_real_binary(BoundOperator::Divide, one, zero);
        let complex = fold_complex_binary(BoundOperator::Divide, one, one, zero, zero);

        assert_eq!(real, Err(ConstantOperationError::DivisionByZero));

        assert_eq!(
            complex,
            Ok(ConstantValueKind::Complex {
                real: RealConstantBits::Binary32(0x7f80_0000),
                imaginary: RealConstantBits::Binary32(0x7f80_0000),
            })
        );
    }

    #[test]
    fn real_and_integer_widening_do_not_use_host_floats() {
        let real = convert_real(RealConstantBits::Binary32(0x3fc0_0000), RepresentationRole::ScalarR64);

        let integer = integer_to_real(
            &IntegerConstant::new(IntegerSign::NonNegative, [42]),
            RepresentationRole::ScalarR32,
        );

        assert_eq!(real, Ok(RealConstantBits::Binary64(0x3ff8_0000_0000_0000)));
        assert_eq!(integer, Ok(RealConstantBits::Binary32(0x4228_0000)));
    }
}

#[cfg(test)]
mod truncation_tests {
    use super::truncate_real;
    use bray_compiler_known::RepresentationRole;
    use bray_symbols::{ConstantValueKind, NumericDomain, NumericTruncation, RealConstantBits};
    use rustc_apfloat::ieee::Half;
    use rustc_apfloat::{Float, Status};

    #[test]
    fn numeric_truncation_domains_match_every_binary16_value() {
        for target in [
            RepresentationRole::ScalarI8,
            RepresentationRole::ScalarU8,
            RepresentationRole::ScalarI16,
            RepresentationRole::ScalarU32,
        ] {
            let NumericTruncation::RealToInteger { target: integer, range } =
                NumericTruncation::for_roles(RepresentationRole::ScalarR16, target, 64)
                    .expect("fixture `NumericTruncation::for_roles` call must succeed")
            else {
                unreachable!()
            };

            for bits in u16::MIN..=u16::MAX {
                let real = Half::from_bits(u128::from(bits));

                let expected = match target {
                    RepresentationRole::ScalarI8 => real.to_i128(8).status,
                    RepresentationRole::ScalarU8 => real.to_u128(8).status,
                    RepresentationRole::ScalarI16 => real.to_i128(16).status,
                    RepresentationRole::ScalarU32 => real.to_u128(32).status,
                    _ => unreachable!(),
                };

                let value = RealConstantBits::Binary16(bits);

                assert!(
                    super::convert_real(value, RepresentationRole::ScalarR32).is_ok(),
                    "every binary16 bit pattern widens: {bits:x}"
                );

                let valid = super::in_domain(&ConstantValueKind::Real(value), NumericDomain::Range(range));

                assert_eq!(valid, !expected.contains(Status::INVALID_OP), "{target:?} {bits:x}");

                if valid {
                    assert!(
                        truncate_real(
                            value,
                            integer,
                            std::num::NonZeroU16::new(64).expect("fixture non zero u16 must be valid")
                        )
                        .is_ok()
                    );
                }
            }
        }
    }
    #[test]
    fn numeric_truncation_checks_nonfinite_values_and_double_boundaries() {
        use rustc_apfloat::ieee::Double;

        for target in [
            RepresentationRole::ScalarI8,
            RepresentationRole::ScalarU8,
            RepresentationRole::ScalarI32,
            RepresentationRole::ScalarU32,
            RepresentationRole::ScalarI64,
            RepresentationRole::ScalarU64,
            RepresentationRole::ScalarI128,
            RepresentationRole::ScalarU128,
        ] {
            let NumericTruncation::RealToInteger { target: integer, range } =
                NumericTruncation::for_roles(RepresentationRole::ScalarR64, target, 64)
                    .expect("fixture `NumericTruncation::for_roles` call must succeed")
            else {
                unreachable!()
            };

            let (RealConstantBits::Binary64(lower), RealConstantBits::Binary64(upper)) = (range.minimum, range.maximum)
            else {
                unreachable!()
            };

            let mut cases = vec![
                0_u64,
                1,
                (-0.0_f64).to_bits(),
                f64::INFINITY.to_bits(),
                f64::NEG_INFINITY.to_bits(),
                f64::NAN.to_bits(),
                0x7ff0_0000_0000_0001,
                (-0.75_f64).to_bits(),
                (-128.75_f64).to_bits(),
            ];

            for bound in [lower, upper] {
                cases.extend([bound - 1, bound, bound + 1]);
            }

            for bits in cases {
                let value = RealConstantBits::Binary64(bits);
                let real = Double::from_bits(u128::from(bits));

                let representation = target
                    .integer_representation()
                    .expect("fixture `integer_representation` call must succeed");

                let expected = match representation {
                    bray_compiler_known::IntegerRepresentation::Signed(width) => {
                        real.to_i128(usize::from(width)).status
                    }
                    bray_compiler_known::IntegerRepresentation::Unsigned(width) => {
                        real.to_u128(usize::from(width)).status
                    }
                    _ => unreachable!(),
                };

                let valid = super::in_domain(&ConstantValueKind::Real(value), NumericDomain::Range(range));

                assert_eq!(valid, !expected.contains(Status::INVALID_OP), "{target:?} {bits:x}");

                if valid {
                    assert!(
                        truncate_real(
                            value,
                            integer,
                            std::num::NonZeroU16::new(64).expect("fixture non zero u16 must be valid")
                        )
                        .is_ok()
                    );
                }
            }
        }
    }
}
