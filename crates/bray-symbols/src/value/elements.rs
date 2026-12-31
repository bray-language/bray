use std::sync::Arc;

use bray_base::shared_slice;

use bray_symbols_derive::SemanticValue;

use super::{
    ConstantValueData, ConstantValueId, ConstantValueKind, SemanticValueStore, SemanticValueStoreError, TypeData,
};
use crate::{SemanticIds, SymbolIds};

/// How many elements or parts one value of an array holds. A change of one element copies this many IDs on each level, and
/// an array has one level per factor of this size.
const WIDTH: usize = 16;

/// The ordered elements of an array value.
///
/// A long array is a tree. Its parts are slices with the elements in order, and all but the last part have the same
/// length, so an index leads to its part directly. The length alone decides the shape, so equal arrays are the same
/// interned value. Equal parts are interned once, so an array that repeats one element is small, and a change of one
/// element copies only the parts around it.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, SemanticValue)]
#[semantic(family = Constant, check = validate)]
pub struct ConstantElements<I: SemanticIds = SymbolIds> {
    length: u64,
    /// The elements themselves when there are at most [`WIDTH`], and otherwise the parts.
    parts: Arc<[I::ConstantValue]>,
}

impl<I: SemanticIds> ConstantElements<I> {
    /// Makes an array of at most [`WIDTH`] elements, which needs no parts.
    pub fn short(elements: impl Into<Arc<[I::ConstantValue]>>) -> Self {
        let elements = elements.into();

        assert!(elements.len() <= WIDTH, "an array of {} elements needs parts", elements.len());

        Self { length: to_length(elements.len()), parts: elements }
    }

    /// Returns the number of elements.
    pub fn len(&self) -> usize {
        usize::try_from(self.length).expect("the length of a constant array fits the host")
    }

    /// Returns whether there are no elements.
    pub const fn is_empty(&self) -> bool {
        self.length == 0
    }

    /// Returns the values that this value refers to directly: the elements of a short array and the parts of a long one.
    /// Code that follows every reference once sees each distinct part once.
    pub fn parts(&self) -> &[I::ConstantValue] {
        &self.parts
    }

    /// Returns whether [`Self::parts`] are the elements themselves.
    pub const fn has_single_part(&self) -> bool {
        self.length <= WIDTH as u64
    }

    /// Returns how many elements each part but the last one holds.
    const fn part_length(&self) -> u64 {
        let width = WIDTH as u64;
        let mut length = 1;

        while length < self.length.div_ceil(width) {
            length *= width;
        }

        length
    }

    fn validate(&self) -> Result<(), bray_diagnostics::DiagnosticSemanticValueDefect> {
        if to_length(self.parts.len()) == self.length.div_ceil(self.part_length()) {
            Ok(())
        } else {
            Err(bray_diagnostics::DiagnosticSemanticValueDefect::ArrayPartCount)
        }
    }
}

impl ConstantElements {
    /// Makes an array of these elements.
    pub fn new(
        values: &SemanticValueStore,
        elements: impl IntoIterator<Item = ConstantValueId>,
    ) -> Result<Self, SemanticValueStoreError> {
        let elements: Arc<[_]> = shared_slice(elements);

        if elements.len() <= WIDTH {
            return Ok(Self::short(elements));
        }

        let length = to_length(elements.len());

        let slice = slice_of(values, elements[0])?;

        let intern = |length, parts: &[ConstantValueId]| {
            let part = Self { length, parts: shared_slice(parts.iter().copied()) };

            values.intern_constant_value(ConstantValueData::new(slice, ConstantValueKind::Array(part)))
        };

        let mut parts = elements
            .chunks(WIDTH)
            .map(|elements| intern(to_length(elements.len()), elements))
            .collect::<Result<Vec<_>, _>>()?;

        let mut part_length = to_length(WIDTH);

        while parts.len() > WIDTH {
            let full = part_length * to_length(WIDTH);

            parts = (0..)
                .zip(parts.chunks(WIDTH))
                .map(|(index, parts)| match parts {
                    // A part that would only hold another part is that part.
                    [part] => Ok(*part),
                    parts => intern(full.min(length - index * full), parts),
                })
                .collect::<Result<_, _>>()?;

            part_length = full;
        }

        Ok(Self { length, parts: parts.into() })
    }

    /// Makes an array that holds `element` `length` times. The work grows with the logarithm of the length.
    pub fn repeated(
        values: &SemanticValueStore,
        element: ConstantValueId,
        length: usize,
    ) -> Result<Self, SemanticValueStoreError> {
        if length <= WIDTH {
            return Ok(Self::short(shared_slice(std::iter::repeat_n(element, length))));
        }

        let mut result = Self { length: to_length(length), parts: Arc::default() };

        let slice = slice_of(values, element)?;

        let part = |length: u64| {
            let length = usize::try_from(length).expect("a part is shorter than its array");
            let part = ConstantValueKind::Array(Self::repeated(values, element, length)?);

            values.intern_constant_value(ConstantValueData::new(slice, part))
        };

        let part_length = result.part_length();
        let count = usize::try_from(result.length / part_length).expect("an array has at most `WIDTH` parts");
        let rest = result.length % part_length;
        let mut parts = vec![part(part_length)?; count];

        if rest > 0 {
            parts.push(part(rest)?);
        }

        result.parts = parts.into();

        Ok(result)
    }

    /// Returns the element at `index`.
    pub fn get(&self, values: &SemanticValueStore, index: usize) -> Option<ConstantValueId> {
        (index < self.len()).then(|| self.leaf_from(values, to_length(index))[0])
    }

    /// Returns the elements in order.
    pub fn iter<'values>(&'values self, values: &'values SemanticValueStore) -> ConstantElementIter<'values> {
        ConstantElementIter {
            values,
            elements: self,
            next: 0,
            end: self.length,
            leaf: &[],
        }
    }

    /// Returns the elements from `start` up to `end`, or nothing when the array doesn't have all of them.
    pub fn range<'values>(
        &'values self,
        values: &'values SemanticValueStore,
        range: std::ops::Range<usize>,
    ) -> Option<ConstantElementIter<'values>> {
        (range.start <= range.end && range.end <= self.len()).then(|| ConstantElementIter {
            values,
            elements: self,
            next: to_length(range.start),
            end: to_length(range.end),
            leaf: &[],
        })
    }

    /// Returns the array with another value for the element at `index`.
    pub fn with(
        &self,
        values: &SemanticValueStore,
        index: usize,
        value: ConstantValueId,
    ) -> Result<Self, SemanticValueStoreError> {
        let part_length = usize::try_from(self.part_length()).expect("a part is shorter than its array");
        let mut parts = self.parts.to_vec();
        let part = &mut parts[index / part_length];

        *part = if self.has_single_part() {
            value
        } else {
            let data = values.constant_value_data(*part);
            let changed = part_elements(values, *part).with(values, index % part_length, value)?;

            values.intern_constant_value(ConstantValueData::new(data.ty(), ConstantValueKind::Array(changed)))?
        };

        Ok(Self { length: self.length, parts: parts.into() })
    }

    /// Returns how many values [`Self::with`] makes.
    pub const fn change_steps(&self) -> usize {
        let mut steps = 1;
        let mut length = self.length;

        while length > WIDTH as u64 {
            length = length.div_ceil(WIDTH as u64);
            steps += 1;
        }

        steps
    }

    /// Returns the elements from `index` to the end of the smallest part around it.
    fn leaf_from<'values>(
        &'values self,
        values: &'values SemanticValueStore,
        mut index: u64,
    ) -> &'values [ConstantValueId] {
        let mut elements = self;

        let position = |index: u64| usize::try_from(index).expect("a part has at most `WIDTH` entries");

        while !elements.has_single_part() {
            let part_length = elements.part_length();

            elements = part_elements(values, elements.parts[position(index / part_length)]);
            index %= part_length;
        }

        &elements.parts[position(index)..]
    }
}

/// The elements of a constant array in order.
#[derive(Clone)]
pub struct ConstantElementIter<'values> {
    values: &'values SemanticValueStore,
    elements: &'values ConstantElements,
    next: u64,
    end: u64,
    /// The elements from `next` to the end of its smallest part, or nothing when the next step has to look them up.
    leaf: &'values [ConstantValueId],
}

impl Iterator for ConstantElementIter<'_> {
    type Item = ConstantValueId;

    fn next(&mut self) -> Option<Self::Item> {
        if self.next == self.end {
            return None;
        }

        if self.leaf.is_empty() {
            self.leaf = self.elements.leaf_from(self.values, self.next);
        }

        let (first, rest) = self.leaf.split_first().expect("a part has elements up to its end");

        self.leaf = rest;
        self.next += 1;

        Some(*first)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let length = usize::try_from(self.end - self.next).expect("the length of a constant array fits the host");

        (length, Some(length))
    }
}

impl ExactSizeIterator for ConstantElementIter<'_> {}

impl ConstantValueKind {
    /// Makes the value of an array with these elements.
    pub fn array(
        values: &SemanticValueStore,
        elements: impl IntoIterator<Item = ConstantValueId>,
    ) -> Result<Self, SemanticValueStoreError> {
        ConstantElements::new(values, elements).map(Self::Array)
    }
}

/// Returns the type of the parts of an array whose first element is `element`.
fn slice_of(values: &SemanticValueStore, element: ConstantValueId) -> Result<super::TypeId, SemanticValueStoreError> {
    values.intern_type(TypeData::Slice(values.constant_value_data(element).ty()))
}

fn part_elements(values: &SemanticValueStore, part: ConstantValueId) -> &ConstantElements {
    match values.constant_value_data(part).kind() {
        ConstantValueKind::Array(elements) => elements,
        kind => panic!("the parts of a long array are slices, not {kind:?}"),
    }
}

fn to_length(length: usize) -> u64 {
    u64::try_from(length).expect("a length fits u64")
}

#[cfg(test)]
mod tests {
    use super::{ConstantElements, WIDTH};
    use crate::{
        ConstantValueData, ConstantValueId, ConstantValueKind, IntegerConstant, IntegerSign, SemanticValueStore,
        TypeData,
    };

    /// Lengths around those at which an array gets another level.
    const LENGTHS: [usize; 10] = [
        0,
        1,
        WIDTH,
        WIDTH + 1,
        WIDTH * WIDTH - 1,
        WIDTH * WIDTH,
        WIDTH * WIDTH + 1,
        WIDTH * WIDTH + WIDTH + 1,
        WIDTH * WIDTH * WIDTH,
        WIDTH * WIDTH * WIDTH + 3,
    ];

    fn store() -> SemanticValueStore {
        SemanticValueStore::try_new().expect("the store must be available")
    }

    fn number(values: &SemanticValueStore, number: usize) -> ConstantValueId {
        let ty = values.intern_type(TypeData::tuple([])).expect("the type must intern");
        let number = IntegerConstant::new(IntegerSign::NonNegative, number.to_be_bytes());

        values
            .intern_constant_value(ConstantValueData::new(ty, ConstantValueKind::Integer(number)))
            .expect("the number must intern")
    }

    #[test]
    fn elements_keep_their_order_at_every_length() {
        let values = store();

        for length in LENGTHS {
            let expected = (0..length).map(|index| number(&values, index)).collect::<Vec<_>>();
            let elements = ConstantElements::new(&values, expected.iter().copied()).expect("the array must be made");

            assert_eq!(elements.len(), length);
            assert_eq!(elements.validate(), Ok(()));
            assert_eq!(elements.iter(&values).collect::<Vec<_>>(), expected);
            assert_eq!(elements.get(&values, length), None);

            for (index, element) in expected.iter().enumerate() {
                assert_eq!(elements.get(&values, index), Some(*element));
            }

            let middle = length / 3..length - length / 3;

            assert_eq!(
                elements
                    .range(&values, middle.clone())
                    .expect("the range is inside of the array")
                    .collect::<Vec<_>>(),
                expected[middle]
            );

            assert!(elements.range(&values, 0..length + 1).is_none());
        }
    }

    #[test]
    fn equal_arrays_have_equal_parts_however_they_are_made() {
        let values = store();

        let [zero, one] = [0, 1].map(|value| number(&values, value));

        for length in LENGTHS {
            let repeated = ConstantElements::repeated(&values, zero, length).expect("the array must be made");

            let listed =
                ConstantElements::new(&values, std::iter::repeat_n(zero, length)).expect("the array must be made");

            assert_eq!(repeated, listed);

            for index in [0, length / 2, length.saturating_sub(1)] {
                if index < length {
                    let changed = repeated.with(&values, index, one).expect("the array must be made");

                    let listed = ConstantElements::new(
                        &values,
                        (0..length).map(|other| {
                            if other == index {
                                one
                            } else {
                                zero
                            }
                        }),
                    )
                    .expect("the array must be made");

                    assert_eq!(changed, listed);
                    assert_eq!(changed.with(&values, index, zero).expect("the array must be made"), repeated);
                }
            }
        }
    }

    #[test]
    fn a_repeated_element_takes_no_more_room_in_a_longer_array() {
        let values = store();
        let zero = number(&values, 0);

        let elements = ConstantElements::repeated(&values, zero, 1 << 40).expect("the array must be made");

        assert_eq!(elements.len(), 1 << 40);
        assert_eq!(elements.get(&values, (1 << 40) - 1), Some(zero));
        assert_eq!(elements.change_steps(), 10);
    }
}
