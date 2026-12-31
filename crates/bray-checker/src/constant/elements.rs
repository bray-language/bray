use std::num::NonZeroU16;

use bray_bound_tree::BoundOperator;
use bray_compiler_known::{ImplementationHook, IntegerRepresentation, RepresentationRole};
use bray_diagnostics::DiagnosticConstantOperation;
use bray_symbols::{
    ConstantValueData, ConstantValueId, ConstantValueKind, IntegerConstant, RealConstantBits, SemanticValueStore,
    SemanticValueStoreError, TypeData, TypeId,
};
use num_bigint::BigInt;

use super::diagnostic::ConstantDiagnostic;
use super::floating::fold_real_binary;
use super::integer::{fits_integer_representation, from_big_integer, integer_to_usize, to_big_integer};
use super::machine::{fold_machine_integer_binary, normalize_integer, width};
use super::sequence;
use crate::CheckerRequestContext;

/// Evaluates an operation on the elements of arrays, or returns nothing while an element or a type isn't known yet.
pub(super) fn element_value<C: CheckerRequestContext + ?Sized>(
    context: &C,
    target_width: NonZeroU16,
    hook: ImplementationHook,
    arguments: &[ConstantValueId],
    result: TypeId,
) -> Result<Option<ConstantValueId>, SemanticValueStoreError> {
    use ImplementationHook as Hook;

    let values = context.semantic_values();

    let mut arrays = Vec::with_capacity(arguments.len());

    for argument in arguments {
        if hook == Hook::ElementsSplat {
            let value = values.constant_value_data(values.observed_constant_value(*argument)).kind();

            // The place of a value that isn't known yet.
            if !matches!(
                value,
                ConstantValueKind::Integer(_) | ConstantValueKind::Real(_) | ConstantValueKind::Boolean(_)
            ) {
                return Ok(None);
            }

            arrays.push(vec![value]);

            continue;
        }

        let Some(elements) = sequence::elements(values, *argument) else {
            return Ok(None);
        };

        arrays.push(
            elements
                .iter(values)
                .map(|element| values.constant_value_data(element).kind())
                .collect::<Vec<_>>(),
        );
    }

    let TypeData::Array { element, .. } = values.type_data(result) else {
        let [array] = &arrays[..] else {
            panic!("{hook:?} combines the elements of one array");
        };

        let value = combined(hook, array, || operand_role(context, arguments[0]), target_width);

        return values.intern_constant_value(ConstantValueData::new(result, value)).map(Some);
    };

    let element = *element;

    let (Some(role), Some(length)) = (
        context.available_compiler_known_symbols().type_representation(values, element),
        super::array::known_array_length(values, result),
    ) else {
        return Ok(None);
    };

    let elements: Vec<ConstantValueKind> = match (hook, &arrays[..]) {
        (Hook::ElementsLoad, [slice]) => slice[..length].iter().map(|value| (*value).clone()).collect(),
        (Hook::ElementsSplat, [value]) => vec![value[0].clone(); length],
        (Hook::ElementsSelect, [mask, when_true, when_false]) => mask
            .iter()
            .zip(when_true.iter().zip(when_false))
            .map(|(mask, (when_true, when_false))| {
                (*if boolean(mask) {
                    when_true
                } else {
                    when_false
                })
                .clone()
            })
            .collect(),
        (Hook::ElementsPermute, [array, positions]) => positions
            .iter()
            .map(|position| {
                let position = integer_to_usize(integer(position)).expect("a position is a `u8`");

                // Constant values own their parts behind shared allocations.
                array[position % length].clone()
            })
            .collect(),
        (Hook::ElementsInterleaveLow | Hook::ElementsInterleaveHigh, [left, right]) => {
            let start = if hook == Hook::ElementsInterleaveLow {
                0
            } else {
                length / 2
            };

            (0..length)
                .map(|index| {
                    let side = if index % 2 == 0 {
                        left
                    } else {
                        right
                    };

                    side[start + index / 2].clone()
                })
                .collect()
        }
        (Hook::ElementsReinterpret, [array]) => {
            let bytes = array
                .iter()
                .flat_map(|value| bytes(value, operand_role(context, arguments[0]), target_width))
                .collect::<Vec<_>>();

            let size = byte_size(role, target_width);

            (0..length)
                .map(|index| {
                    let mut bits = [0; 8];

                    for (target, source) in bits[..size].iter_mut().zip(bytes.iter().skip(index * size)) {
                        *target = *source;
                    }

                    from_bits(role, u64::from_le_bytes(bits), target_width)
                })
                .collect()
        }
        (Hook::ElementsConvert, [array]) => array.iter().map(|value| converted(value, role, target_width)).collect(),
        (_, [array]) => array.iter().map(|value| unary(hook, value, role, target_width)).collect(),
        (_, [left, right]) => {
            let role = operand_role(context, arguments[0]);

            left.iter()
                .zip(right)
                .map(|(left, right)| binary(hook, left, right, role, target_width))
                .collect()
        }
        (_, arrays) => panic!("{hook:?} doesn't take {} arrays", arrays.len()),
    };

    let elements = elements
        .into_iter()
        .map(|value| values.intern_constant_value(ConstantValueData::new(element, value)))
        .collect::<Result<Vec<_>, _>>()?;

    values
        .intern_constant_value(ConstantValueData::new(result, ConstantValueKind::array(values, elements)?))
        .map(Some)
}

/// Reports a division by a vector with a zero, like a division of one value by zero.
pub(super) fn check_divisors(
    values: &SemanticValueStore,
    hook: ImplementationHook,
    arguments: &[ConstantValueId],
) -> Result<(), ConstantDiagnostic> {
    let (ImplementationHook::ElementsDivide, [_, divisors]) = (hook, arguments) else {
        return Ok(());
    };

    for divisor in sequence::elements(values, *divisors)
        .into_iter()
        .flat_map(|divisors| divisors.iter(values))
    {
        if let ConstantValueKind::Real(divisor) = values.constant_value_data(divisor).kind() {
            fold_real_binary(BoundOperator::Divide, *divisor, *divisor)
                .map_err(|error| ConstantDiagnostic::operation(DiagnosticConstantOperation::Divide, error))?;
        }
    }

    Ok(())
}

/// Returns the scalar type of the elements of an argument.
fn operand_role<C: CheckerRequestContext + ?Sized>(context: &C, argument: ConstantValueId) -> RepresentationRole {
    let values = context.semantic_values();
    let array = values.constant_value_data(values.observed_constant_value(argument)).ty();

    let (TypeData::Array { element, .. } | TypeData::Slice(element)) = values.type_data(array) else {
        panic!("an operation on elements takes arrays");
    };

    context
        .available_compiler_known_symbols()
        .type_representation(values, *element)
        .expect("an operation on elements works on scalars")
}

fn combined(
    hook: ImplementationHook,
    array: &[&ConstantValueKind],
    role: impl FnOnce() -> RepresentationRole,
    target_width: NonZeroU16,
) -> ConstantValueKind {
    use ImplementationHook as Hook;

    match hook {
        Hook::ElementsAny => ConstantValueKind::Boolean(array.iter().copied().any(boolean)),
        Hook::ElementsAll => ConstantValueKind::Boolean(array.iter().copied().all(boolean)),
        Hook::ElementsBits => {
            let bits = array
                .iter()
                .enumerate()
                .fold(0, |bits, (index, value)| bits | u64::from(boolean(value)) << index);

            ConstantValueKind::Integer(IntegerConstant::from_u64(bits))
        }
        Hook::ElementsSmallest | Hook::ElementsLargest => {
            let elements = array.iter().map(|value| to_big_integer(integer(value)));

            let limit = if hook == Hook::ElementsSmallest {
                elements.min()
            } else {
                elements.max()
            };

            ConstantValueKind::Integer(from_big_integer(limit.expect("an array of an operation has elements")))
        }
        Hook::ElementsSum | Hook::ElementsSumOverflows => {
            let role = role();
            let mut elements = array.iter().map(|value| (*value).clone()).collect::<Vec<_>>();
            let mut overflows = false;

            while elements.len() > 1 {
                let high = elements.split_off(elements.len() / 2);

                elements = elements
                    .iter()
                    .zip(&high)
                    .map(|(low, high)| {
                        overflows |= hook == Hook::ElementsSumOverflows
                            && boolean(&binary(Hook::ElementsAddOverflows, low, high, role, target_width));

                        binary(Hook::ElementsAdd, low, high, role, target_width)
                    })
                    .collect();
            }

            if hook == Hook::ElementsSumOverflows {
                ConstantValueKind::Boolean(overflows)
            } else {
                elements.pop().expect("an array of an operation has elements")
            }
        }
        _ => panic!("{hook:?} doesn't combine the elements of an array"),
    }
}

fn unary(
    hook: ImplementationHook,
    value: &ConstantValueKind,
    role: RepresentationRole,
    target_width: NonZeroU16,
) -> ConstantValueKind {
    match (hook, value) {
        (ImplementationHook::ElementsNegate, ConstantValueKind::Real(value)) => {
            ConstantValueKind::Real(value.negated())
        }
        (ImplementationHook::ElementsNegate, value) => wrapped(-to_big_integer(integer(value)), role, target_width),
        (ImplementationHook::ElementsBitNot, ConstantValueKind::Boolean(value)) => ConstantValueKind::Boolean(!value),
        (ImplementationHook::ElementsBitNot, value) => wrapped(-to_big_integer(integer(value)) - 1, role, target_width),
        _ => panic!("{hook:?} doesn't take one array"),
    }
}

fn binary(
    hook: ImplementationHook,
    left: &ConstantValueKind,
    right: &ConstantValueKind,
    role: RepresentationRole,
    target_width: NonZeroU16,
) -> ConstantValueKind {
    use ImplementationHook as Hook;

    let operator = match hook {
        Hook::ElementsAdd => BoundOperator::Add,
        Hook::ElementsSubtract => BoundOperator::Subtract,
        Hook::ElementsMultiply => BoundOperator::Multiply,
        Hook::ElementsDivide => BoundOperator::Divide,
        Hook::ElementsEqual => BoundOperator::Equal,
        Hook::ElementsLessThan => BoundOperator::Less,
        Hook::ElementsLessThanOrEqual => BoundOperator::LessEqual,
        Hook::ElementsBitAnd => BoundOperator::BitwiseAnd,
        Hook::ElementsBitOr => BoundOperator::BitwiseOr,
        Hook::ElementsBitXor => BoundOperator::BitwiseXor,
        Hook::ElementsShiftLeft => BoundOperator::ShiftLeft,
        Hook::ElementsShiftRight => BoundOperator::ShiftRight,
        Hook::ElementsMinimum | Hook::ElementsMaximum => {
            let smaller =
                (hook == Hook::ElementsMinimum) == (to_big_integer(integer(left)) <= to_big_integer(integer(right)));

            return if smaller {
                left.clone()
            } else {
                right.clone()
            };
        }
        Hook::ElementsSaturatingAdd | Hook::ElementsSaturatingSubtract | Hook::ElementsSaturatingMultiply => {
            let (left, right) = (to_big_integer(integer(left)), to_big_integer(integer(right)));

            let exact = match hook {
                Hook::ElementsSaturatingAdd => left + right,
                Hook::ElementsSaturatingSubtract => left - right,
                _ => left * right,
            };

            let (smallest, largest) = limits(role, target_width);

            return ConstantValueKind::Integer(from_big_integer(exact.clamp(smallest, largest)));
        }
        Hook::ElementsAddOverflows | Hook::ElementsSubtractOverflows | Hook::ElementsMultiplyOverflows => {
            // A real operation has a result for every pair.
            if let ConstantValueKind::Real(_) = left {
                return ConstantValueKind::Boolean(false);
            }

            let (left, right) = (to_big_integer(integer(left)), to_big_integer(integer(right)));

            let exact = match hook {
                Hook::ElementsAddOverflows => left + right,
                Hook::ElementsSubtractOverflows => left - right,
                _ => left * right,
            };

            let fits = fits_integer_representation(&from_big_integer(exact), integer_type(role), || target_width);

            return ConstantValueKind::Boolean(!fits);
        }
        _ => panic!("{hook:?} doesn't take two arrays"),
    };

    match (left, right) {
        (ConstantValueKind::Real(left), ConstantValueKind::Real(right)) => {
            fold_real_binary(operator, *left, *right).expect("a real operation has a result, unless it divides by zero")
        }
        (ConstantValueKind::Boolean(left), ConstantValueKind::Boolean(right)) => {
            ConstantValueKind::Boolean(match hook {
                Hook::ElementsBitAnd => left & right,
                Hook::ElementsBitOr => left | right,
                Hook::ElementsBitXor => left ^ right,
                _ => panic!("{hook:?} doesn't work on Booleans"),
            })
        }
        (left, right) => {
            let representation = integer_type(role);

            let count = matches!(hook, Hook::ElementsShiftLeft | Hook::ElementsShiftRight).then(|| {
                let width = BigInt::from(width(representation, target_width));
                let count = to_big_integer(integer(right)) % &width;

                from_big_integer((count + &width) % width)
            });

            fold_machine_integer_binary(
                operator,
                integer(left),
                count.as_ref().unwrap_or_else(|| integer(right)),
                representation,
                target_width,
            )
            .expect("an operation on integer elements has a result for every value")
        }
    }
}

fn converted(value: &ConstantValueKind, target: RepresentationRole, target_width: NonZeroU16) -> ConstantValueKind {
    match value {
        ConstantValueKind::Integer(value) => match target {
            RepresentationRole::ScalarR32 => single(machine_integer(value) as f32),
            RepresentationRole::ScalarR64 => double(machine_integer(value) as f64),
            _ => wrapped(to_big_integer(value), target, target_width),
        },
        ConstantValueKind::Real(value) => {
            let value = match *value {
                RealConstantBits::Binary32(bits) => f64::from(f32::from_bits(bits)),
                RealConstantBits::Binary64(bits) => f64::from_bits(bits),
                other => panic!("an operation on elements doesn't take {other:?}"),
            };

            match target {
                RepresentationRole::ScalarR32 => single(value as f32),
                RepresentationRole::ScalarR64 => double(value),
                _ => {
                    let (smallest, largest) = limits(target, target_width);

                    // An `i128` holds more than the limits of every element type.
                    ConstantValueKind::Integer(from_big_integer(BigInt::from(value as i128).clamp(smallest, largest)))
                }
            }
        }
        other => panic!("an operation on elements doesn't convert {other:?}"),
    }
}

/// Returns the smallest and the largest integer of an element type.
fn limits(role: RepresentationRole, target_width: NonZeroU16) -> (BigInt, BigInt) {
    let representation = integer_type(role);
    let width = u32::from(width(representation, target_width));

    if signed(representation) {
        let limit = BigInt::from(1_i128 << (width - 1));

        (-&limit, limit - 1)
    } else {
        (BigInt::ZERO, BigInt::from((1_i128 << width) - 1))
    }
}

fn single(value: f32) -> ConstantValueKind {
    ConstantValueKind::Real(RealConstantBits::Binary32(value.to_bits()))
}

fn double(value: f64) -> ConstantValueKind {
    ConstantValueKind::Real(RealConstantBits::Binary64(value.to_bits()))
}

fn machine_integer(value: &IntegerConstant) -> i128 {
    i128::try_from(to_big_integer(value)).expect("an element has at most 64 bits")
}

fn byte_size(role: RepresentationRole, target_width: NonZeroU16) -> usize {
    match role {
        RepresentationRole::ScalarR32 => 4,
        RepresentationRole::ScalarR64 => 8,
        _ => usize::from(width(integer_type(role), target_width) / 8),
    }
}

/// Returns the bytes of an element, with the lowest one first.
fn bytes(value: &ConstantValueKind, role: RepresentationRole, target_width: NonZeroU16) -> Vec<u8> {
    let bits = match value {
        ConstantValueKind::Real(RealConstantBits::Binary32(bits)) => i128::from(*bits),
        ConstantValueKind::Real(RealConstantBits::Binary64(bits)) => i128::from(*bits),
        value => machine_integer(integer(value)),
    };

    bits.to_le_bytes()[..byte_size(role, target_width)].to_vec()
}

fn from_bits(role: RepresentationRole, bits: u64, target_width: NonZeroU16) -> ConstantValueKind {
    match role {
        RepresentationRole::ScalarR32 | RepresentationRole::ScalarR64 => ConstantValueKind::Real(
            RealConstantBits::from_bits(role, u128::from(bits)).expect("a real element has its format"),
        ),
        _ => wrapped(BigInt::from(bits), role, target_width),
    }
}

fn wrapped(value: BigInt, role: RepresentationRole, target_width: NonZeroU16) -> ConstantValueKind {
    normalize_integer(
        ConstantValueKind::Integer(from_big_integer(value)),
        integer_type(role),
        target_width,
    )
}

fn integer_type(role: RepresentationRole) -> IntegerRepresentation {
    role.integer_representation()
        .expect("an integer operation works on integer elements")
}

const fn signed(representation: IntegerRepresentation) -> bool {
    matches!(
        representation,
        IntegerRepresentation::Signed(_) | IntegerRepresentation::TargetSigned
    )
}

fn boolean(value: &ConstantValueKind) -> bool {
    let ConstantValueKind::Boolean(value) = value else {
        panic!("an element of a mask is a Boolean, not {value:?}");
    };

    *value
}

fn integer(value: &ConstantValueKind) -> &IntegerConstant {
    let ConstantValueKind::Integer(value) = value else {
        panic!("an integer element is an integer constant, not {value:?}");
    };

    value
}
