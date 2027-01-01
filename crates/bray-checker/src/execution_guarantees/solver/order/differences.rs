use std::borrow::Cow;

use hashbrown::{HashMap, HashTable};
use num_bigint::{BigInt, Sign};

use super::super::interned::Interned;
use super::terms::Sum;

/// Pairs of sums with the same difference. A limit for one pair is a limit for all of them. The newest sums can be
/// removed again.
///
/// Most pairs are the only one with their difference, and a limit for them says nothing about others. A pair is separate
/// when its sums only add and have no part in common. Each difference has at most one separate pair, so separate pairs
/// aren't kept until another pair has the same difference.
#[derive(Default)]
pub(super) struct Differences {
    sums: Vec<Summary>,
    /// The sums that aren't only one value, in order.
    longer: Vec<usize>,
    /// The sum with each number.
    by_number: HashMap<u128, usize>,
    table: HashTable<usize>,
    groups: Vec<Group>,
    /// The group that each pair joined.
    joined: Vec<usize>,
    /// The same without the first pair of each group.
    repeated: Vec<usize>,
    /// How many pairs there were when each sum was added.
    marks: Vec<usize>,
}

/// Numbers for what a sum adds and for what it subtracts. Each one adds up a number for each part. Only the last 128 bits
/// count, and they keep sums and differences. So pairs with the same difference are found without calculating it.
#[derive(Default)]
struct Summary {
    added: u128,
    subtracted: u128,
}

impl Summary {
    fn of(sum: &Sum) -> Self {
        Self::from_parts(sum.iter().map(|(part, factor)| (*part, Cow::Borrowed(factor))))
    }

    fn from_parts<'a>(parts: impl Iterator<Item = (usize, Cow<'a, BigInt>)>) -> Self {
        let mut summary = Self::default();

        for (part, factor) in parts {
            let number = if factor.sign() == Sign::Minus {
                &mut summary.subtracted
            } else {
                &mut summary.added
            };

            *number = number.wrapping_add(part_number(part).wrapping_mul(magnitude(&factor)));
        }

        summary
    }

    const fn number(&self) -> u128 {
        self.added.wrapping_sub(self.subtracted)
    }

    const fn only_adds(&self) -> bool {
        self.subtracted == 0
    }

    /// Returns the summary of the difference of two sums that have no part in common.
    const fn minus(&self, other: &Self) -> Self {
        Self {
            added: self.added.wrapping_add(other.subtracted),
            subtracted: self.subtracted.wrapping_add(other.added),
        }
    }
}

struct Group {
    number: u128,
    first: (usize, usize),
    others: Vec<(usize, usize)>,
}

impl Differences {
    /// The group that each pair joined, in order, without the first pair of each group.
    pub(super) fn repeated(&self) -> &[usize] {
        &self.repeated
    }

    pub(super) fn pairs(&self, group: usize) -> impl Iterator<Item = (usize, usize)> {
        let Group { first, others, .. } = &self.groups[group];

        std::iter::once(*first).chain(others.iter().copied())
    }

    pub(super) fn count(&self, group: usize) -> usize {
        1 + self.groups[group].others.len()
    }

    /// Adds the last sum with its pairs. Two single values have a difference of their own, so they only matter next to a
    /// pair with a longer sum.
    pub(super) fn add_last(&mut self, sums: &Interned<Sum>) {
        let last = sums.len() - 1;

        self.marks.push(self.joined.len());

        let summary = Summary::of(&sums.keys()[last]);

        self.by_number.insert(summary.number(), last);
        self.sums.push(summary);

        if is_value(&sums.keys()[last]) {
            for index in 0..self.longer.len() {
                self.add_pair(sums, last, self.longer[index]);
            }
        } else {
            for other in 0..last {
                self.add_pair(sums, last, other);
            }

            self.longer.push(last);
        }
    }

    pub(super) fn truncate(&mut self, sums: usize) {
        let Some(joined) = self.marks.get(sums).copied() else {
            return;
        };

        for group in self.joined.drain(joined..).rev() {
            if self.groups[group].others.pop().is_some() {
                self.repeated.pop();
            } else {
                let number = self.groups[group].number;

                self.table
                    .find_entry(hash(number), |other| *other == group)
                    .expect("each group is in the table")
                    .remove();

                self.groups.pop();
            }
        }

        while self.longer.pop_if(|sum| *sum >= sums).is_some() {}

        self.marks.truncate(sums);

        for summary in self.sums.drain(sums..) {
            self.by_number.remove(&summary.number());
        }
    }

    fn add_pair(&mut self, sums: &Interned<Sum>, left: usize, right: usize) {
        // The opposite pair has the opposite difference, so one of the two stands for both.
        let number = self.sums[left].number().wrapping_sub(self.sums[right].number());
        let opposite = number.wrapping_neg();

        let (number, left, right) = if number <= opposite {
            (number, left, right)
        } else {
            (opposite, right, left)
        };

        let [parts, other_parts] = [left, right].map(|sum| &sums.keys()[sum]);

        let known = self.table.find(hash(number), |group| {
            let Group { number: other, first: (first, second), .. } = &self.groups[*group];

            *other == number
                && difference(parts, other_parts).eq(difference(&sums.keys()[*first], &sums.keys()[*second]))
        });

        if let Some(group) = known.copied() {
            return self.join(group, (left, right));
        }

        let has_shared_part = share_part(parts, other_parts);

        if !has_shared_part && self.sums[left].only_adds() && self.sums[right].only_adds() {
            return;
        }

        let group = self.groups.len();

        self.groups.push(Group { number, first: (left, right), others: Vec::new() });

        self.joined.push(group);

        self.table
            .insert_unique(hash(number), group, |group| hash(self.groups[*group].number));

        if let Some(separate) = self.separate_pair(sums, (left, right), has_shared_part) {
            self.join(group, separate);
        }
    }

    fn join(&mut self, group: usize, pair: (usize, usize)) {
        self.groups[group].others.push(pair);
        self.joined.push(group);
        self.repeated.push(group);
    }

    /// Returns the pair with the same difference whose sums only add and have no part in common, when there are such sums.
    fn separate_pair(
        &self,
        sums: &Interned<Sum>,
        (left, right): (usize, usize),
        has_shared_part: bool,
    ) -> Option<(usize, usize)> {
        let difference = |left: usize, right: usize| difference(&sums.keys()[left], &sums.keys()[right]);

        let Summary { added, subtracted } = if has_shared_part {
            Summary::from_parts(difference(left, right))
        } else {
            self.sums[left].minus(&self.sums[right])
        };

        let (added, subtracted) = (*self.by_number.get(&added)?, *self.by_number.get(&subtracted)?);

        // Different sums can have one number.
        difference(left, right)
            .eq(difference(added, subtracted))
            .then_some((added, subtracted))
    }
}

fn share_part(left: &Sum, right: &Sum) -> bool {
    let (short, long) = if left.len() < right.len() {
        (left, right)
    } else {
        (right, left)
    };

    short
        .iter()
        .any(|(part, _)| long.binary_search_by_key(part, |(other, _)| *other).is_ok())
}

/// Whether a sum is zero or a single value.
fn is_value(sum: &Sum) -> bool {
    match sum.as_slice() {
        [] => true,
        [(_, factor)] => *factor == BigInt::from(1),
        _ => false,
    }
}

/// Returns the parts of `left - right` in order.
fn difference<'a>(left: &'a Sum, right: &'a Sum) -> impl Iterator<Item = (usize, Cow<'a, BigInt>)> {
    let mut left = left.iter().peekable();
    let mut right = right.iter().peekable();

    std::iter::from_fn(move || {
        loop {
            let part = match (left.peek(), right.peek()) {
                (Some((left, _)), Some((right, _))) => *left.min(right),
                (Some((part, _)), None) | (None, Some((part, _))) => *part,
                (None, None) => return None,
            };

            let added = left.next_if(|(other, _)| *other == part).map(|(_, factor)| factor);
            let removed = right.next_if(|(other, _)| *other == part).map(|(_, factor)| factor);

            match (added, removed) {
                (Some(added), Some(removed)) if added == removed => {}
                (Some(added), Some(removed)) => return Some((part, Cow::Owned(added - removed))),
                (Some(added), None) => return Some((part, Cow::Borrowed(added))),
                (None, Some(removed)) => return Some((part, Cow::Owned(-removed))),
                (None, None) => unreachable!("one of the sums has the part"),
            }
        }
    })
}

/// The last 128 bits of a factor without its sign.
fn magnitude(factor: &BigInt) -> u128 {
    let mut digits = factor.iter_u64_digits();

    let [low, high] = [(); 2].map(|()| u128::from(digits.next().unwrap_or(0)));

    low | high << 64
}

/// Spreads the parts over all numbers. A multiple of one part must not be the number of another one, as a single
/// multiplication would make it.
fn part_number(part: usize) -> u128 {
    let [low, high] = [2 * part as u64, 2 * part as u64 + 1].map(|seed| {
        let mut mixed = (seed + 1).wrapping_mul(0x9e37_79b9_7f4a_7c15);

        mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);

        mixed ^ (mixed >> 31)
    });

    u128::from(low) | u128::from(high) << 64
}

#[expect(clippy::cast_possible_truncation, reason = "the upper half depends on all bits of the number")]
const fn hash(number: u128) -> u64 {
    (number ^ (number >> 64)) as u64
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use num_bigint::BigInt;

    use super::super::super::interned::Interned;
    use super::super::terms::Sum;
    use super::{Differences, Summary, difference};

    const PARTS: usize = 4;

    /// Adds different sums of a few parts, which each count from `least` to 2 times.
    fn add_sums(sums: &mut Interned<Sum>, differences: &mut Differences, least: i64, count: usize, state: &mut u64) {
        while sums.len() < count {
            let sum = (0..PARTS)
                .map(|part| {
                    *state = state.wrapping_mul(0x5851_f42d_4c95_7f2d).wrapping_add(1);

                    let choices = u64::try_from(3 - least).expect("there are choices");
                    let factor = i64::try_from((*state >> 33) % choices).expect("a small number") + least;

                    (part, BigInt::from(factor))
                })
                .filter(|(_, factor)| *factor != BigInt::ZERO)
                .collect::<Sum>();

            if sums.insert(sum).1 {
                differences.add_last(sums);
            }
        }
    }

    /// The groups of two or more pairs, with the pair that stands for the positive difference.
    fn shared(differences: &Differences) -> BTreeSet<BTreeSet<(usize, usize)>> {
        let groups = (0..differences.groups.len()).map(|group| differences.pairs(group).collect());

        groups.filter(|pairs: &BTreeSet<_>| pairs.len() > 1).collect()
    }

    fn expected(sums: &Interned<Sum>, differences: &Differences) -> BTreeSet<BTreeSet<(usize, usize)>> {
        let mut groups = BTreeMap::<Vec<(usize, BigInt)>, BTreeSet<_>>::new();

        for left in 0..sums.len() {
            for right in (0..sums.len()).filter(|right| *right != left) {
                let number = |sum: usize| differences.sums[sum].number();

                if number(left).wrapping_sub(number(right)) < number(right).wrapping_sub(number(left)) {
                    let difference = difference(&sums.keys()[left], &sums.keys()[right])
                        .map(|(part, factor)| (part, factor.into_owned()))
                        .collect();

                    groups.entry(difference).or_default().insert((left, right));
                }
            }
        }

        groups.into_values().filter(|pairs| pairs.len() > 1).collect()
    }

    #[test]
    fn all_pairs_that_share_a_difference_are_found() {
        for seed in 0..40 {
            for least in [0, -1] {
                let mut state = seed;
                let mut sums = Interned::new();
                let mut differences = Differences::default();

                // The parts of a sum are sums themselves.
                for sum in std::iter::once(Vec::new()).chain((0..PARTS).map(|part| vec![(part, BigInt::from(1))])) {
                    sums.insert(sum);
                    differences.add_last(&sums);
                }

                for (count, kept) in [(20, 12), (24, 9), (16, 16)] {
                    add_sums(&mut sums, &mut differences, least, count, &mut state);

                    assert_eq!(shared(&differences), expected(&sums, &differences));

                    sums.truncate(kept);
                    differences.truncate(kept);

                    assert_eq!(shared(&differences), expected(&sums, &differences));
                }
            }
        }
    }

    #[test]
    fn a_multiple_of_a_part_has_its_own_number() {
        for part in 0..64 {
            for factor in 2..=4 {
                for other in (0..256).filter(|other| *other != part) {
                    let [multiple, other] = [(part, factor), (other, 1)]
                        .map(|(part, factor)| Summary::of(&vec![(part, BigInt::from(factor))]).number());

                    assert_ne!(multiple, other);
                }
            }
        }
    }
}
