use std::ops::Range;
use std::sync::Arc;

use bray_base::SpacedNumbers;

use crate::stable::is_body;

/// Identifies a region across the edits of a source.
///
/// The key follows from the declaration that owns the region, not from the place of the declaration. Two regions with
/// the same key by chance cost reuse and nothing else, because a reader compares what the regions hold.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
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
#[derive(Clone, Debug)]
pub struct SourceRegions(Arc<RegionList>);

#[derive(Debug)]
struct RegionList {
    regions: Box<[Region]>,
    /// The number of a region is a pair of one of these and a bit for bodies.
    slots: SpacedNumbers,
}

#[derive(Clone, Copy, Debug)]
struct Region {
    key: RegionKey,
    /// The number of tokens up to the end of the region.
    token_end: usize,
}

impl SourceRegions {
    const SLOT_BITS: u32 = u32::BITS - 1;

    /// Numbers regions in source order. A region that `previous` has too keeps its number.
    pub(crate) fn new(regions: &[(RegionKey, usize)], previous: Option<&Self>) -> Self {
        let regions = regions
            .iter()
            .map(|(key, token_end)| Region { key: *key, token_end: *token_end })
            .collect::<Box<[_]>>();

        let slots = if let Some(Self(previous)) = previous {
            SpacedNumbers::continued(
                previous.regions.iter().map(|region| region.key).zip(previous.slots.iter()),
                regions.iter().map(|region| region.key),
                Self::SLOT_BITS,
            )
        } else {
            SpacedNumbers::new(regions.len(), Self::SLOT_BITS)
        };

        Self(Arc::new(RegionList { regions, slots }))
    }

    /// Returns the numbers of the bodies in source order.
    pub fn bodies(&self) -> impl Iterator<Item = u32> + '_ {
        self.numbers().filter(|number| is_body(*number))
    }

    /// Returns the numbers of the regions in source order.
    pub fn numbers(&self) -> impl Iterator<Item = u32> + '_ {
        self.0
            .regions
            .iter()
            .zip(self.0.slots.iter())
            .map(|(region, slot)| slot * 2 + u32::from(region.key.is_body))
    }

    /// Returns the number of tokens up to the end of each region in source order.
    pub fn token_ends(&self) -> impl Iterator<Item = usize> + '_ {
        self.0.regions.iter().map(|region| region.token_end)
    }

    /// Returns whether a region is a body.
    pub const fn is_body(region: u32) -> bool {
        is_body(region)
    }

    /// Returns which tokens belong to a region.
    pub(crate) fn tokens(&self, number: u32) -> Option<Range<usize>> {
        let regions = &self.0.regions;
        let position = self.0.slots.position(number / 2)?;
        let region = regions[position];

        if region.key.is_body != is_body(number) {
            return None;
        }

        let start = position.checked_sub(1).map_or(0, |previous| regions[previous].token_end);

        Some(start..region.token_end)
    }
}

#[cfg(test)]
mod tests {
    use super::{RegionKey, SourceRegions};

    fn regions(owners: &[u64], previous: Option<&SourceRegions>) -> SourceRegions {
        let regions = owners
            .iter()
            .enumerate()
            .map(|(index, owner)| (RegionKey::new(*owner, owner % 2 == 1), index + 1))
            .collect::<Vec<_>>();

        SourceRegions::new(&regions, previous)
    }

    #[test]
    fn a_region_finds_its_tokens() {
        let fresh = regions(&[1, 2, 3, 4], None);
        let continued = regions(&[9, 1, 2, 8, 4, 7], Some(&fresh));

        for regions in [fresh, continued] {
            for (index, number) in regions.numbers().enumerate() {
                assert_eq!(regions.tokens(number), Some(index..index + 1));

                // The surface and a body never share a number.
                assert_eq!(regions.tokens(number ^ 1), None);
            }
        }
    }

    #[test]
    fn bodies_have_odd_numbers() {
        let fresh = regions(&[1, 2, 3], None);
        let continued = regions(&[1, 5, 2, 4, 3], Some(&fresh));

        assert_eq!(
            continued.numbers().map(|number| number % 2).collect::<Vec<_>>(),
            [1, 1, 0, 0, 1]
        );

        assert_eq!(continued.bodies().count(), 3);
        assert!(fresh.numbers().all(|number| continued.tokens(number).is_some()));
    }
}
