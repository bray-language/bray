use std::collections::BTreeSet;
use std::ops::Range;
use std::sync::Arc;

/// Identifies a region across the edits of a source.
///
/// The key follows from the declaration that owns the region, not from the place of the declaration. Two regions with
/// the same key by chance cost reuse and nothing else, because a reader compares what the regions hold.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct RegionKey {
    owner: u64,
    is_body: bool,
}

impl RegionKey {
    /// Creates the key of a body or of a part of the surface from a hash that names the declaration and the part.
    pub const fn new(owner: u64, is_body: bool) -> Self {
        Self { owner, is_body }
    }
}

/// The regions of a source in source order.
#[derive(Clone, Debug, Default)]
pub struct SourceRegions(Arc<[Region]>);

#[derive(Clone, Copy, Debug)]
struct Region {
    key: RegionKey,
    number: u32,
    /// The number of tokens up to the end of the region.
    token_end: usize,
}

impl SourceRegions {
    /// The numbers of regions are pairs of a slot and a bit for bodies. This is the end of the slots.
    const SLOT_END: u32 = 1 << 31;

    /// Numbers regions in source order. A region that `previous` has too keeps its number.
    pub(crate) fn new(regions: &[(RegionKey, usize)], previous: Option<&Self>) -> Self {
        let slots = if let Some(previous) = previous {
            let mut slots = previous.kept_slots(regions.iter().map(|(key, _)| *key));

            fill_slots(&mut slots, Self::SLOT_END);

            slots.into_iter().map(|slot| slot.expect("every region has a slot")).collect()
        } else {
            let distance = Self::distance(regions.len());

            (1..).take(regions.len()).map(|place: u32| place * distance).collect::<Vec<_>>()
        };

        Self(
            regions
                .iter()
                .zip(slots)
                .map(|((key, token_end), slot)| Region {
                    key: *key,
                    number: slot * 2 + u32::from(key.is_body),
                    token_end: *token_end,
                })
                .collect(),
        )
    }

    /// Returns the distance between the slots of `count` regions that continue no others.
    ///
    /// The same distance serves many counts, so one more region in a source moves only the ones behind it.
    fn distance(count: usize) -> u32 {
        let places = u32::try_from(count + 1).expect("a source has fewer regions than bytes");

        Self::SLOT_END / places.next_power_of_two()
    }

    /// Returns the slots of the regions with the same keys. Regions that changed their order have none.
    fn kept_slots(&self, keys: impl Iterator<Item = RegionKey>) -> Vec<Option<u32>> {
        let known = self
            .0
            .iter()
            .map(|region| (region.key, region.number / 2))
            .collect::<std::collections::BTreeMap<_, _>>();

        let found = keys.map(|key| known.get(&key).copied()).collect::<Vec<_>>();
        let kept = longest_increase(&found);

        found
            .into_iter()
            .enumerate()
            .map(|(index, slot)| slot.filter(|_| kept.contains(&index)))
            .collect()
    }

    /// Returns the numbers of the bodies in source order.
    pub fn bodies(&self) -> impl Iterator<Item = u32> + '_ {
        self.0.iter().filter(|region| region.key.is_body).map(|region| region.number)
    }

    /// Returns the numbers of the regions in source order.
    pub(crate) fn numbers(&self) -> impl Iterator<Item = u32> + '_ {
        self.0.iter().map(|region| region.number)
    }

    /// Returns which tokens belong to a region.
    pub(crate) fn tokens(&self, number: u32) -> Option<Range<usize>> {
        // Most sources continue no others, so the place follows from the number.
        let expected = ((number / 2 / Self::distance(self.0.len())) as usize).wrapping_sub(1);

        let index = if self.0.get(expected).is_some_and(|region| region.number == number) {
            expected
        } else {
            self.0.binary_search_by_key(&number, |region| region.number).ok()?
        };

        let start = index.checked_sub(1).map_or(0, |previous| self.0[previous].token_end);

        Some(start..self.0[index].token_end)
    }
}

/// Returns the places of a longest subsequence of present values that increase.
fn longest_increase(values: &[Option<u32>]) -> BTreeSet<usize> {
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

    std::iter::successors(ends.last().map(|(_, index)| *index), |index| before[*index]).collect()
}

/// Gives every place without a slot one between its neighbors, so that slots below `end` increase.
///
/// When the neighbors leave too little room, the slots around the place are spread again. The range that this takes in
/// doubles until its room is the square of its places. So a place that takes many edits moves few slots per edit.
fn fill_slots(slots: &mut [Option<u32>], end: u32) {
    let mut next = 0;

    while let Some(start) = slots[next..].iter().position(Option::is_none).map(|index| next + index) {
        let mut range = start..end_of_gap(slots, start);
        let mut widening = 0;

        loop {
            // Slot 0 stays free, so both neighbors are exclusive.
            let low = range
                .start
                .checked_sub(1)
                .map_or(0, |index| slots[index].expect("slots before a gap are set"));

            let high = slots.get(range.end).map_or(end, |slot| slot.expect("a gap ends at a slot"));

            let room = u64::from(high - low - 1);
            let count = range.len() as u64;
            let is_whole = range == (0..slots.len());

            if room >= count && (widening == 0 || is_whole || room >= count.saturating_mul(count)) {
                for (index, slot) in slots[range.clone()].iter_mut().enumerate() {
                    let distance = u64::from(high - low) * (index as u64 + 1) / (count + 1);

                    *slot = Some(low + u32::try_from(distance).expect("a slot lies between its neighbors"));
                }

                break;
            }

            assert!(!is_whole, "a source has fewer regions than bytes");

            widening = range.len().max(1);

            let wider_end = (range.end + widening).min(slots.len());

            range = range.start.saturating_sub(widening)..end_of_gap(slots, wider_end);
        }

        next = range.end;
    }
}

/// Returns the first place from `start` on with a slot.
fn end_of_gap(slots: &[Option<u32>], start: usize) -> usize {
    slots[start..]
        .iter()
        .position(Option::is_some)
        .map_or(slots.len(), |index| start + index)
}

#[cfg(test)]
mod tests {
    use super::{RegionKey, SourceRegions, fill_slots};

    fn regions(owners: &[u64], previous: Option<&SourceRegions>) -> SourceRegions {
        let regions = owners
            .iter()
            .enumerate()
            .map(|(index, owner)| (RegionKey::new(*owner, owner % 2 == 1), index + 1))
            .collect::<Vec<_>>();

        let regions = SourceRegions::new(&regions, previous);
        let numbers = regions.numbers().collect::<Vec<_>>();

        assert!(numbers.is_sorted_by(|left, right| left < right), "{numbers:?}");

        for (number, owner) in numbers.iter().zip(owners) {
            assert_eq!(number % 2 == 1, owner % 2 == 1);
        }

        regions
    }

    /// Returns which of the regions `after` have the number that they had in `before`.
    fn kept(before: &[u64], after: &[u64]) -> Vec<u64> {
        let previous = regions(before, None);
        let updated = regions(after, Some(&previous));

        after
            .iter()
            .zip(updated.numbers())
            .filter(|(owner, number)| {
                before
                    .iter()
                    .zip(previous.numbers())
                    .any(|(other, previous)| other == *owner && previous == *number)
            })
            .map(|(owner, _)| *owner)
            .collect()
    }

    #[test]
    fn other_regions_keep_their_numbers() {
        assert_eq!(kept(&[1, 2, 3], &[9, 1, 8, 2, 7, 3, 6]), [1, 2, 3]);
        assert_eq!(kept(&[1, 2, 3, 4], &[1, 4]), [1, 4]);
        assert_eq!(kept(&[1, 2, 3], &[1, 2, 3]), [1, 2, 3]);
        assert_eq!(kept(&[], &[1]), [0; 0]);
    }

    #[test]
    fn one_more_region_moves_only_the_ones_behind_it_in_a_fresh_source() {
        let before = regions(&[1, 2, 3, 4], None).numbers().collect::<Vec<_>>();
        let after = regions(&[1, 2, 9, 3, 4], None).numbers().collect::<Vec<_>>();

        assert_eq!(before[..2], after[..2]);
    }

    #[test]
    fn a_region_finds_its_tokens() {
        let fresh = regions(&[1, 2, 3, 4], None);
        let continued = regions(&[9, 1, 2, 8, 4, 7], Some(&fresh));

        for regions in [fresh, continued] {
            for (index, number) in regions.numbers().enumerate() {
                assert_eq!(regions.tokens(number), Some(index..index + 1));
            }

            assert_eq!(regions.tokens(1), None);
            assert_eq!(regions.tokens(u32::MAX), None);
        }
    }

    #[test]
    fn a_moved_region_gets_another_number() {
        assert_eq!(kept(&[1, 2, 3, 4, 5], &[5, 1, 2, 3, 4]), [1, 2, 3, 4]);
        assert_eq!(kept(&[1, 2, 3, 4, 5], &[2, 3, 4, 5, 1]), [2, 3, 4, 5]);
    }

    #[test]
    fn a_full_gap_moves_few_slots() {
        for place in [0, 50, 100] {
            let mut owners = (0..100).collect::<Vec<_>>();
            let mut current = regions(&owners, None);
            let mut moved = 0;

            for owner in 100..5_000 {
                owners.insert(place, owner);

                let updated = regions(&owners, Some(&current));
                let mut numbers = updated.numbers().collect::<Vec<_>>();

                numbers.remove(place);

                moved += numbers
                    .iter()
                    .zip(current.numbers())
                    .filter(|(left, right)| *left != right)
                    .count();

                current = updated;
            }

            assert!(moved < 4_900 * 40, "{moved} slots moved at {place}");
        }
    }

    #[test]
    fn a_range_with_as_many_slots_as_places_is_filled() {
        let mut slots = vec![None, Some(1), None, Some(2), Some(3), None];

        fill_slots(&mut slots, 7);

        assert_eq!(slots, (1..7).map(Some).collect::<Vec<_>>());
    }
}
