use std::collections::HashMap;
use std::hash::Hash;
use std::sync::Arc;

/// Numbers for the entries of a list, which increase with gaps between them.
///
/// A later version of the list keeps the numbers of its old entries and takes the numbers of new ones from the gaps. So
/// a number names one entry in every version, and the order of the numbers is the order of the list.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct SpacedNumbers {
    numbers: Arc<[u32]>,
    /// The numbers of a list that continues no other are the multiples of two to this power.
    distance_bits: u32,
}

impl SpacedNumbers {
    /// Numbers a list of `count` entries that continues no other. All numbers lie between zero and two to the power
    /// `bits`, both exclusive.
    ///
    /// The distance is the same for many counts, so one more entry changes only the numbers behind it.
    pub fn new(count: usize, bits: u32) -> Self {
        let distance_bits = Self::distance_bits(count, bits);

        let numbers = (1..)
            .take(count)
            .map(|place: u32| place << distance_bits)
            .collect();

        Self { numbers, distance_bits }
    }

    /// Numbers a list with the entries `keys`. An entry that `previous` has too keeps its number, unless it moved among
    /// the others or the gap at a new entry beside it is full.
    ///
    /// The key of an entry has to be the same in every version of the list.
    pub fn continued<K: Eq + Hash>(
        previous: impl IntoIterator<Item = (K, u32)>,
        keys: impl IntoIterator<Item = K>,
        bits: u32,
    ) -> Self {
        let previous = previous.into_iter().collect::<HashMap<_, _>>();
        let mut numbers = keys.into_iter().map(|key| previous.get(&key).copied()).collect::<Vec<_>>();
        let distance_bits = Self::distance_bits(numbers.len(), bits);

        keep_longest_increase(&mut numbers);
        fill_gaps(&mut numbers, 1 << bits);

        let numbers = numbers
            .into_iter()
            .map(|number| number.expect("every entry has a number"))
            .collect();

        Self { numbers, distance_bits }
    }

    fn distance_bits(count: usize, bits: u32) -> u32 {
        assert!(bits < u32::BITS, "the end of the range is a number too");

        let places = u32::try_from(count + 1).expect("a list is never longer than its range of numbers");

        bits.checked_sub(places.next_power_of_two().ilog2())
            .expect("a list is never longer than its range of numbers")
    }

    /// Returns the numbers in the order of the list.
    pub fn iter(&self) -> impl ExactSizeIterator<Item = u32> + '_ {
        self.numbers.iter().copied()
    }

    /// Returns the number of the entry at `position`.
    ///
    /// # Panics
    ///
    /// Panics when the list has no such entry.
    pub fn number(&self, position: usize) -> u32 {
        self.numbers[position]
    }

    /// Returns the position of the entry with `number`.
    pub fn position(&self, number: u32) -> Option<usize> {
        // Most lists continue no other, so the position follows from the number.
        let expected = ((number >> self.distance_bits) as usize).wrapping_sub(1);

        if self.numbers.get(expected) == Some(&number) {
            Some(expected)
        } else {
            self.numbers.binary_search(&number).ok()
        }
    }
}

/// Removes the fewest values so that the rest increases.
fn keep_longest_increase(values: &mut [Option<u32>]) {
    // The place of the smallest value that ends an increase of each length, and the place before each value.
    let mut ends = Vec::<(u32, usize)>::new();
    let mut before = vec![None; values.len()];

    for (index, value) in values.iter().enumerate() {
        let Some(value) = *value else {
            continue;
        };

        let length = ends.partition_point(|(end, _)| *end < value);

        before[index] = length.checked_sub(1).map(|previous| ends[previous].1);

        if length == ends.len() {
            ends.push((value, index));
        } else {
            ends[length] = (value, index);
        }
    }

    let mut next = ends.last().map(|(_, index)| *index);

    for index in (0..values.len()).rev() {
        if next == Some(index) {
            next = before[index];
        } else {
            values[index] = None;
        }
    }
}

/// Gives every place without a number one between its neighbors, so that numbers below `end` increase.
///
/// When the neighbors leave too little room, the numbers around the place are spread again. The range that this takes in
/// doubles until its room is the square of its places. So a place that takes many edits moves few numbers per edit.
fn fill_gaps(numbers: &mut [Option<u32>], end: u32) {
    let mut next = 0;

    while let Some(start) = numbers[next..].iter().position(Option::is_none).map(|index| next + index) {
        let mut range = start..end_of_gap(numbers, start);
        let mut widening = 0;

        loop {
            // Number 0 stays free, so both neighbors are exclusive.
            let low = range
                .start
                .checked_sub(1)
                .map_or(0, |index| numbers[index].expect("places before a gap have a number"));

            let high = numbers.get(range.end).map_or(end, |number| number.expect("a gap ends at a number"));

            let room = u64::from(high - low - 1);
            let count = range.len() as u64;
            let is_whole = range == (0..numbers.len());

            if room >= count && (widening == 0 || is_whole || room >= count.saturating_mul(count)) {
                for (index, number) in numbers[range.clone()].iter_mut().enumerate() {
                    let distance = u64::from(high - low) * (index as u64 + 1) / (count + 1);

                    *number = Some(low + u32::try_from(distance).expect("a number lies between its neighbors"));
                }

                break;
            }

            assert!(!is_whole, "a list is never longer than its range of numbers");

            widening = range.len().max(1);

            let wider_end = (range.end + widening).min(numbers.len());

            range = range.start.saturating_sub(widening)..end_of_gap(numbers, wider_end);
        }

        next = range.end;
    }
}

/// Returns the first place from `start` on with a number.
fn end_of_gap(numbers: &[Option<u32>], start: usize) -> usize {
    numbers[start..]
        .iter()
        .position(Option::is_some)
        .map_or(numbers.len(), |index| start + index)
}

#[cfg(test)]
mod tests {
    use super::{SpacedNumbers, fill_gaps};

    const BITS: u32 = 31;

    fn numbers(keys: &[u64], previous: Option<(&[u64], &SpacedNumbers)>) -> SpacedNumbers {
        let numbers = match previous {
            Some((old, previous)) => {
                SpacedNumbers::continued(old.iter().copied().zip(previous.iter()), keys.iter().copied(), BITS)
            }
            None => SpacedNumbers::new(keys.len(), BITS),
        };

        let all = numbers.iter().collect::<Vec<_>>();

        assert_eq!(all.len(), keys.len());
        assert!(all.is_sorted_by(|left, right| left < right), "{all:?}");
        assert!(all.iter().all(|number| *number > 0 && *number < 1 << BITS), "{all:?}");

        numbers
    }

    /// Returns which of the entries `after` have the number that they had in `before`.
    fn kept(before: &[u64], after: &[u64]) -> Vec<u64> {
        let previous = numbers(before, None);
        let updated = numbers(after, Some((before, &previous)));

        after
            .iter()
            .zip(updated.iter())
            .filter(|(key, number)| before.iter().zip(previous.iter()).any(|old| old == (*key, *number)))
            .map(|(key, _)| *key)
            .collect()
    }

    #[test]
    fn other_entries_keep_their_numbers() {
        assert_eq!(kept(&[1, 2, 3], &[9, 1, 8, 2, 7, 3, 6]), [1, 2, 3]);
        assert_eq!(kept(&[1, 2, 3, 4], &[1, 4]), [1, 4]);
        assert_eq!(kept(&[1, 2, 3], &[1, 2, 3]), [1, 2, 3]);
        assert_eq!(kept(&[], &[1]), [0; 0]);
    }

    #[test]
    fn a_moved_entry_gets_another_number() {
        assert_eq!(kept(&[1, 2, 3, 4, 5], &[5, 1, 2, 3, 4]), [1, 2, 3, 4]);
        assert_eq!(kept(&[1, 2, 3, 4, 5], &[2, 3, 4, 5, 1]), [2, 3, 4, 5]);
    }

    #[test]
    fn one_more_entry_moves_only_the_ones_behind_it_in_a_list_that_continues_no_other() {
        let before = SpacedNumbers::new(4, BITS);
        let after = SpacedNumbers::new(5, BITS);

        assert!(before.iter().eq(after.iter().take(4)));
    }

    #[test]
    fn an_entry_is_found_by_its_number() {
        let fresh = numbers(&[1, 2, 3, 4], None);
        let continued = numbers(&[9, 1, 2, 8, 4, 7], Some((&[1, 2, 3, 4], &fresh)));

        for numbers in [fresh, continued] {
            for (position, number) in numbers.iter().enumerate() {
                assert_eq!(numbers.position(number), Some(position));
                assert_eq!(numbers.number(position), number);
            }

            assert_eq!(numbers.position(0), None);
            assert_eq!(numbers.position(1), None);
            assert_eq!(numbers.position(u32::MAX), None);
        }
    }

    #[test]
    fn a_full_gap_moves_few_numbers() {
        for place in [0, 50, 100] {
            let mut keys = (0..100).collect::<Vec<_>>();
            let mut current = numbers(&keys, None);
            let mut moved = 0;

            for key in 100..5_000 {
                let before = keys.clone();

                keys.insert(place, key);

                let updated = numbers(&keys, Some((&before, &current)));
                let mut others = updated.iter().collect::<Vec<_>>();

                others.remove(place);

                moved += others.iter().zip(current.iter()).filter(|(left, right)| *left != right).count();

                current = updated;
            }

            assert!(moved < 4_900 * 40, "{moved} numbers moved at {place}");
        }
    }

    #[test]
    fn a_range_with_as_many_numbers_as_entries_is_filled() {
        let mut numbers = vec![None, Some(1), None, Some(2), Some(3), None];

        fill_gaps(&mut numbers, 7);

        assert_eq!(numbers, (1..7).map(Some).collect::<Vec<_>>());
        assert!(SpacedNumbers::new(7, 3).iter().eq(1..8));
    }
}
