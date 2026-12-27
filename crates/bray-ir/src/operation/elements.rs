use std::sync::Arc;

use bray_base::shared_slice;

use crate::{MirBinaryOperator, MirOperand, MirUnaryOperator};

/// An operation on the elements of arrays that a processor can do for all of them at once.
///
/// The operands and the result are arrays of integers, reals or Booleans, unless a variant says otherwise.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum MirElementOperation {
    /// Applies an operator to each element. Integers wrap.
    Unary(MirUnaryOperator),
    /// Applies an operator to each pair of elements. Integers wrap, and a shift takes its count modulo the bit width.
    Binary(MirBinaryOperator),
    /// Takes the smaller integer of each pair.
    Minimum,
    /// Takes the larger integer of each pair.
    Maximum,
    /// Adds each pair of integers, giving the nearest limit of the integer type for a sum outside it.
    SaturatingAdd,
    /// Subtracts each pair of integers, giving the nearest limit of the integer type for a difference outside it.
    SaturatingSubtract,
    /// Multiplies each pair of integers, giving the nearest limit of the integer type for a product outside it.
    SaturatingMultiply,
    /// Takes each element from the second operand where the first is true, and from the third elsewhere.
    Select,
    /// Whether an element is true.
    Any,
    /// Whether every element is true.
    All,
    /// An integer with one bit for each element, from the lowest bit up.
    Bits,
    /// Takes each element from the position that the second operand gives. A position after the last one counts from the
    /// start again.
    Permute,
    /// Alternates the elements of the lower halves of two arrays.
    InterleaveLow,
    /// Alternates the elements of the upper halves of two arrays.
    InterleaveHigh,
    /// Converts each element, keeping the low bits of integers and rounding reals. A real outside the target integer
    /// type gives the nearest limit, and a NaN gives zero.
    Convert,
    /// Reads the bytes as an array of another type, with zeros after the last one.
    Reinterpret,
    /// Adds the upper half to the lower half until one element is left. Integers wrap.
    Sum,
    /// Whether an addition of [`Self::Sum`] is outside the integer type.
    SumOverflows,
    /// The smallest integer.
    Smallest,
    /// The largest integer.
    Largest,
    /// Copies the first elements of a borrowed slice, which has enough of them.
    Load,
    /// Copies one borrowed value to every element.
    Splat,
}

/// One operation on the elements of arrays with its evaluated operands.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct MirElements {
    operation: MirElementOperation,
    pub(crate) operands: Arc<[MirOperand]>,
}

impl MirElements {
    /// Creates one operation with its operands in evaluation order.
    pub fn new(operation: MirElementOperation, operands: impl IntoIterator<Item = MirOperand>) -> Self {
        Self { operation, operands: shared_slice(operands) }
    }

    /// Returns the selected operation.
    pub const fn operation(&self) -> MirElementOperation {
        self.operation
    }

    /// Returns the operands in evaluation order.
    pub fn operands(&self) -> &[MirOperand] {
        &self.operands
    }
}
