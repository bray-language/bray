use super::ImplementationHook;

impl ImplementationHook {
    /// Whether this hook implements a recognized numeric policy, whose body the compiler provides for each type.
    pub const fn is_numeric_policy(self) -> bool {
        matches!(
            self,
            Self::NumericTruncate
                | Self::NumericTruncationSupported
                | Self::NumericTruncationDomain
                | Self::NumericSaturate
                | Self::NumericSaturationSupported
                | Self::NumericSaturationDomain
                | Self::NumericConversionLossless
                | Self::NumericRoundingSupported
                | Self::NumericRoundingDomain
                | Self::IntegerCheckedConvert
        ) || self.rounding_rule().is_some()
            || self.is_integer_arithmetic()
            || self.is_integer_bit_operation()
            || self.is_element_operation()
    }

    /// Whether this hook asks which types a numeric policy supports.
    pub const fn is_numeric_support_query(self) -> bool {
        matches!(
            self,
            Self::NumericTruncationSupported
                | Self::NumericSaturationSupported
                | Self::NumericConversionLossless
                | Self::NumericRoundingSupported
        )
    }

    /// Whether this hook asks whether a numeric policy accepts a value.
    pub const fn is_numeric_domain_query(self) -> bool {
        matches!(
            self,
            Self::NumericTruncationDomain | Self::NumericSaturationDomain | Self::NumericRoundingDomain
        )
    }

    /// Returns the rule of a rounding conversion.
    pub const fn rounding_rule(self) -> Option<crate::RoundingRule> {
        Some(match self {
            Self::NumericRoundNearestEven => crate::RoundingRule::NearestEven,
            Self::NumericRoundTowardZero => crate::RoundingRule::TowardZero,
            Self::NumericRoundTowardNegativeInfinity => crate::RoundingRule::TowardNegativeInfinity,
            Self::NumericRoundTowardPositiveInfinity => crate::RoundingRule::TowardPositiveInfinity,
            Self::NumericRoundAwayFromZero => crate::RoundingRule::AwayFromZero,
            _ => return None,
        })
    }

    /// Whether this operation branches on its inputs, so every call runs its compiler-provided body.
    pub const fn branches(self) -> bool {
        self.is_integer_arithmetic()
            || self.is_ordering_method()
            || self.rounding_rule().is_some()
            || matches!(self, Self::IntegerCheckedConvert | Self::NumericSaturate)
    }

    /// Whether this hook is an integer operation that gives a result where the operator has an asserted requirement.
    pub const fn is_integer_arithmetic(self) -> bool {
        matches!(
            self,
            Self::IntegerWrappingAdd
                | Self::IntegerWrappingSubtract
                | Self::IntegerWrappingMultiply
                | Self::IntegerSaturatingAdd
                | Self::IntegerSaturatingSubtract
                | Self::IntegerSaturatingMultiply
                | Self::IntegerCheckedAdd
                | Self::IntegerCheckedSubtract
                | Self::IntegerCheckedMultiply
                | Self::IntegerCheckedDivide
                | Self::IntegerCheckedRemainder
                | Self::IntegerCheckedShiftLeft
                | Self::IntegerCheckedShiftRight
        )
    }

    /// Whether this hook is an integer operation that counts, rotates or reverses bits.
    pub const fn is_integer_bit_operation(self) -> bool {
        matches!(
            self,
            Self::IntegerCountOnes
                | Self::IntegerCountLeadingZeros
                | Self::IntegerCountTrailingZeros
                | Self::IntegerRotateLeft
                | Self::IntegerRotateRight
                | Self::IntegerReverseBytes
        )
    }

    /// Whether this hook is an operation on the elements of arrays that a processor can do for all of them at once.
    pub const fn is_element_operation(self) -> bool {
        matches!(
            self,
            Self::ElementsAdd
                | Self::ElementsSubtract
                | Self::ElementsMultiply
                | Self::ElementsDivide
                | Self::ElementsNegate
                | Self::ElementsAddOverflows
                | Self::ElementsSubtractOverflows
                | Self::ElementsMultiplyOverflows
                | Self::ElementsBitAnd
                | Self::ElementsBitOr
                | Self::ElementsBitXor
                | Self::ElementsBitNot
                | Self::ElementsShiftLeft
                | Self::ElementsShiftRight
                | Self::ElementsEqual
                | Self::ElementsLessThan
                | Self::ElementsLessThanOrEqual
                | Self::ElementsMinimum
                | Self::ElementsMaximum
                | Self::ElementsSaturatingAdd
                | Self::ElementsSaturatingSubtract
                | Self::ElementsSaturatingMultiply
                | Self::ElementsSelect
                | Self::ElementsAny
                | Self::ElementsAll
                | Self::ElementsBits
                | Self::ElementsPermute
                | Self::ElementsInterleaveLow
                | Self::ElementsInterleaveHigh
                | Self::ElementsConvert
                | Self::ElementsReinterpret
                | Self::ElementsSum
                | Self::ElementsSumOverflows
                | Self::ElementsSmallest
                | Self::ElementsLargest
                | Self::ElementsLoad
                | Self::ElementsSplat
        )
    }
}
