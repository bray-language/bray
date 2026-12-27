use bray_compiler_known::{
    ImplementationHook, IntegerRepresentation, NumericRepresentationKind, RepresentationRole, ScalarShape,
};

use super::RealConstantBits;
use crate::{AvailableCompilerKnownSymbols, SemanticValueStore, TypeId};

/// The supported truncation policy for a selected pair of scalar representations.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NumericTruncation {
    /// Integer truncation retains the low target bits with the established signedness policy.
    Integer {
        /// Source integer representation.
        source: IntegerRepresentation,
        /// Target integer representation.
        target: IntegerRepresentation,
    },
    /// Every source value converts without information loss.
    Lossless,
    /// Real inputs must lie in this range before rounding toward zero.
    RealToInteger {
        /// Target integer representation.
        target: IntegerRepresentation,
        /// The inputs whose integer part the target type can hold.
        range: RealRange,
    },
}

/// The real numbers between two bounds of the same format.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RealRange {
    /// The lower bound.
    pub minimum: RealConstantBits,
    /// Whether the lower bound itself belongs to the range.
    pub minimum_inclusive: bool,
    /// The upper bound.
    pub maximum: RealConstantBits,
    /// Whether the upper bound itself belongs to the range.
    pub maximum_inclusive: bool,
}

/// The values that a numeric policy accepts, for a pair of types that it supports.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NumericDomain {
    /// Every value.
    All,
    /// Every real number except NaN.
    NotNan,
    /// The real numbers of a range.
    Range(RealRange),
}

impl NumericDomain {
    /// Returns the domain of the policy that `hook` asks about, for the Target and Source types of its instance, or
    /// nothing when the policy doesn't support these types.
    pub fn for_instance(
        values: &SemanticValueStore,
        symbols: &AvailableCompilerKnownSymbols,
        callable: crate::CallableInstanceData,
        hook: ImplementationHook,
        pointer_width: u16,
    ) -> Option<Self> {
        let (source, target) = instance_types(values, callable);

        Self::for_roles(
            hook,
            symbols.type_representation(values, source)?,
            symbols.type_representation(values, target)?,
            pointer_width,
        )
    }

    /// Returns the domain of the policy that `hook` asks about, or nothing when the policy doesn't support the types.
    pub fn for_roles(
        hook: ImplementationHook,
        source: RepresentationRole,
        target: RepresentationRole,
        pointer_width: u16,
    ) -> Option<Self> {
        match hook {
            ImplementationHook::NumericTruncationSupported | ImplementationHook::NumericTruncationDomain => {
                Some(match NumericTruncation::for_roles(source, target, pointer_width)? {
                    NumericTruncation::Integer { .. } | NumericTruncation::Lossless => Self::All,
                    NumericTruncation::RealToInteger { range, .. } => Self::Range(range),
                })
            }
            ImplementationHook::NumericSaturationSupported | ImplementationHook::NumericSaturationDomain => {
                match NumericTruncation::for_roles(source, target, pointer_width)? {
                    NumericTruncation::Integer { .. } => Some(Self::All),
                    NumericTruncation::RealToInteger { .. } => Some(Self::NotNan),
                    // Only an integer type has limits that a value can stop at.
                    NumericTruncation::Lossless => None,
                }
            }
            ImplementationHook::NumericConversionLossless => {
                let target = ScalarShape::for_role(target, pointer_width)?;

                ScalarShape::for_role(source, pointer_width)?
                    .converts_losslessly_to(target)
                    .then_some(Self::All)
            }
            ImplementationHook::NumericRoundingSupported | ImplementationHook::NumericRoundingDomain => {
                match (source.numeric_kind()?, target.numeric_kind()?) {
                    (NumericRepresentationKind::Real, NumericRepresentationKind::Integer) => {
                        Some(Self::Range(limits(source, target, pointer_width)?))
                    }
                    (
                        NumericRepresentationKind::Integer | NumericRepresentationKind::Real,
                        NumericRepresentationKind::Real,
                    ) => Some(Self::All),
                    _ => None,
                }
            }
            _ => panic!("{hook:?} doesn't ask about a numeric policy"),
        }
    }
}

/// Returns the Source and the Target type of an instance of a recognized numeric policy.
fn instance_types(values: &SemanticValueStore, callable: crate::CallableInstanceData) -> (TypeId, TypeId) {
    let substitution = values.generic_substitution_data(callable.substitution());

    let [target, source] = substitution.bindings() else {
        panic!("recognized numeric policy retains its Target and Source type arguments");
    };

    let (crate::GenericArgument::Type(target), crate::GenericArgument::Type(source)) =
        (target.argument(), source.argument())
    else {
        panic!("recognized numeric policy arguments are types");
    };

    (source, target)
}

/// Returns the positive power of two of a real type, which is infinity when the type has no such value.
///
/// # Panics
///
/// Panics when the type isn't real, or when the power is below the smallest normal exponent.
pub fn real_power_of_two(role: RepresentationRole, power: i16) -> RealConstantBits {
    let (width, precision) = role.real_format().expect("a real type has a format");

    let exponent_bits = width - precision;
    let bias = (1_i16 << (exponent_bits - 1)) - 1;

    let exponent = if power > bias {
        (1_u128 << exponent_bits) - 1
    } else {
        u128::try_from(power + bias).expect("the power has a normal exponent")
    };

    RealConstantBits::from_bits(role, exponent << (precision - 1)).expect("a power of two fits its IEEE format")
}

/// Returns the values of a real type between the minimum and the maximum of an integer type.
fn limits(source: RepresentationRole, target: RepresentationRole, pointer_width: u16) -> Option<RealRange> {
    let (_, precision) = source.real_format()?;

    let (bits, signed) = target.integer_representation()?.shape(pointer_width);

    let power = |power: u16| real_power_of_two(source, i16::try_from(power).expect("an integer width is small"));

    let magnitude = bits - u16::from(signed);
    let above = power(magnitude);

    // The maximum is one less than a power of two. A type with fewer digits has no value between the two.
    let (maximum, maximum_inclusive) = if magnitude <= precision {
        let maximum = above.to_bits() - (1_u128 << (precision - magnitude));

        (
            RealConstantBits::from_bits(source, maximum).expect("the maximum has the format of its successor"),
            true,
        )
    } else {
        (above, false)
    };

    let (minimum, minimum_inclusive) = if signed {
        // A minimum that the type can't hold gives negative infinity, which isn't an integer.
        (above.negated(), above != infinity(source))
    } else {
        (
            RealConstantBits::from_bits(source, 0).expect("zero fits every IEEE format"),
            true,
        )
    };

    Some(RealRange {
        minimum,
        minimum_inclusive,
        maximum,
        maximum_inclusive,
    })
}

fn infinity(role: RepresentationRole) -> RealConstantBits {
    real_power_of_two(role, i16::MAX)
}

/// Returns the integer representation of `T` in an instance of a recognized integer policy, which has the one type
/// argument `T`, or nothing when `T` isn't an integer type.
pub fn integer_policy_representation(
    values: &SemanticValueStore,
    symbols: &AvailableCompilerKnownSymbols,
    callable: crate::CallableInstanceData,
) -> Option<IntegerRepresentation> {
    let substitution = values.generic_substitution_data(callable.substitution());

    let [argument] = substitution.bindings() else {
        panic!("recognized integer policy retains its one type argument");
    };

    let crate::GenericArgument::Type(ty) = argument.argument() else {
        panic!("recognized integer policy argument is a type");
    };

    symbols.type_representation(values, ty)?.integer_representation()
}

impl NumericTruncation {
    /// Classifies a recognized numeric policy instance with its checked Target, Source parameters.
    pub fn for_instance(
        values: &SemanticValueStore,
        symbols: &AvailableCompilerKnownSymbols,
        callable: crate::CallableInstanceData,
        pointer_width: u16,
    ) -> Option<Self> {
        let (source, target) = instance_types(values, callable);

        Self::for_types(values, symbols, source, target, pointer_width)
    }

    /// Classifies checked source and target types for the selected pointer width.
    pub fn for_types(
        values: &SemanticValueStore,
        symbols: &AvailableCompilerKnownSymbols,
        source: TypeId,
        target: TypeId,
        pointer_width: u16,
    ) -> Option<Self> {
        Self::for_roles(
            symbols.type_representation(values, source)?,
            symbols.type_representation(values, target)?,
            pointer_width,
        )
    }

    /// Derives the supported conversion and its complete source-format input domain.
    pub fn for_roles(source: RepresentationRole, target: RepresentationRole, pointer_width: u16) -> Option<Self> {
        if let (Some(source), Some(target)) = (source.integer_representation(), target.integer_representation()) {
            return Some(Self::Integer { source, target });
        }

        if let (Some((_, precision)), Some(integer)) = (source.real_format(), target.integer_representation()) {
            let (bits, signed) = integer.shape(pointer_width);

            let magnitude = bits - u16::from(signed);

            let power =
                |power: u16| real_power_of_two(source, i16::try_from(power).expect("an integer width is small"));

            let maximum = power(magnitude);

            let (minimum, minimum_inclusive) = if !signed {
                (power(0), false)
            } else if magnitude < precision {
                // The value one below the minimum is exact only when the source type has a digit for it.
                let below = maximum.to_bits() | (1_u128 << (precision - 1 - magnitude));

                (
                    RealConstantBits::from_bits(source, below).expect("the bound has the format of its power"),
                    false,
                )
            } else {
                // No source value between this inclusive bound and its predecessor truncates to the minimum.
                (maximum, maximum != infinity(source))
            };

            return Some(Self::RealToInteger {
                target: integer,
                range: RealRange {
                    minimum: minimum.negated(),
                    minimum_inclusive,
                    maximum,
                    maximum_inclusive: false,
                },
            });
        }

        if target.numeric_kind() != Some(NumericRepresentationKind::Real) {
            return None;
        }

        let source = ScalarShape::for_role(source, pointer_width)?;
        let target = ScalarShape::for_role(target, pointer_width)?;

        source.converts_losslessly_to(target).then_some(Self::Lossless)
    }
}

#[cfg(test)]
mod tests {
    use super::NumericTruncation;
    use bray_compiler_known::{IntegerRepresentation, RepresentationRole};

    #[test]
    fn truncation_type_domains_share_lossless_conversion_rules() {
        for (source, target, expected) in [
            (RepresentationRole::ScalarU128, RepresentationRole::ScalarI8, true),
            (RepresentationRole::ScalarR64, RepresentationRole::ScalarU8, true),
            (RepresentationRole::ScalarR16, RepresentationRole::ScalarR128, true),
            (RepresentationRole::ScalarI32, RepresentationRole::ScalarR64, true),
            (RepresentationRole::ScalarR64, RepresentationRole::ScalarR32, false),
            (RepresentationRole::ScalarI64, RepresentationRole::ScalarR32, false),
            (RepresentationRole::ScalarU128, RepresentationRole::ScalarR128, false),
            (RepresentationRole::ScalarBool, RepresentationRole::ScalarBool, false),
            (RepresentationRole::ScalarChar, RepresentationRole::ScalarU32, false),
            (RepresentationRole::ScalarC64, RepresentationRole::ScalarR64, false),
        ] {
            assert_eq!(NumericTruncation::for_roles(source, target, 64).is_some(), expected);
        }
    }

    #[test]
    fn real_to_target_integer_bounds_follow_the_selected_pointer_width() {
        for (width, signed, unsigned) in [
            (32, RepresentationRole::ScalarI32, RepresentationRole::ScalarU32),
            (64, RepresentationRole::ScalarI64, RepresentationRole::ScalarU64),
            (128, RepresentationRole::ScalarI128, RepresentationRole::ScalarU128),
        ] {
            for source in [
                RepresentationRole::ScalarR16,
                RepresentationRole::ScalarR32,
                RepresentationRole::ScalarR64,
                RepresentationRole::ScalarR128,
            ] {
                for (target, fixed) in [
                    (RepresentationRole::ScalarIsize, signed),
                    (RepresentationRole::ScalarUsize, unsigned),
                ] {
                    let NumericTruncation::RealToInteger { range, .. } =
                        NumericTruncation::for_roles(source, target, width)
                            .expect("fixture `NumericTruncation::for_roles` call must succeed")
                    else {
                        unreachable!()
                    };

                    let NumericTruncation::RealToInteger { range: fixed_range, .. } =
                        NumericTruncation::for_roles(source, fixed, width)
                            .expect("fixture `NumericTruncation::for_roles` call must succeed")
                    else {
                        unreachable!()
                    };

                    assert_eq!(range, fixed_range);
                }
            }
        }

        assert!(matches!(
            NumericTruncation::for_roles(RepresentationRole::ScalarUsize, RepresentationRole::ScalarI8, 32),
            Some(NumericTruncation::Integer {
                source: IntegerRepresentation::TargetUnsigned,
                target: IntegerRepresentation::Signed(8)
            })
        ));
    }
}
