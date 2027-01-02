/// What a built-in operator on integers checks while a program runs.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum DiagnosticIntegerCheck {
    /// The negated value fits in its type.
    Negation,
    /// A sum fits in its type.
    Addition,
    /// A difference fits in its type.
    Subtraction,
    /// A product fits in its type.
    Multiplication,
    /// A quotient fits in its type.
    Division,
    /// A power fits in its type.
    Power,
    /// A divisor is not zero.
    Divisor,
    /// A shift moves the bits by less than the width of the type.
    ShiftAmount {
        /// The width of the type.
        bits: u16,
    },
    /// An exponent is not negative.
    Exponent,
}

/// What an index or a slice range checks while a program runs.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum DiagnosticBoundsCheck {
    /// An index has an element.
    Index,
    /// A range does not start after its end.
    SliceStart,
    /// A range does not end after the last element.
    SliceEnd,
}
