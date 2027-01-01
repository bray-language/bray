use std::borrow::Cow;

use hashbrown::hash_map::Entry;
use hashbrown::{HashMap, HashTable};
use num_bigint::{BigInt, Sign};

use super::super::interned::Interned;
use super::terms::Sum;

/// Pairs of sums with the same difference. A limit for one pair is a limit for all of them. The newest sums can be
/// removed again.
///
/// Most pairs are the only one with their difference, and a limit for them says nothing about others. Two pairs with
/// the same difference always have parts in common, so only sums that share a part are compared.
///
/// When many sums add the same `h`, as in `a + h`, `b + h` and `c + h`, any two of them have the same difference as
/// what they add it to. That would be far more pairs than sums, so they have no group. They follow from the group of
/// `h`, which has one pair for each of these sums.
#[derive(Default)]
pub(super) struct Differences {
    /// The number of each sum. A sum that only stands for an opposite has none.
    numbers: Vec<Option<u128>>,
    by_number: HashMap<u128, usize>,
    /// The sums that each part occurs in.
    occurrences: HashMap<usize, Vec<usize>>,
    groups: Vec<Group>,
    /// The group of each sum that is the difference of a pair, or the opposite of one.
    by_sum: HashMap<usize, usize>,
    /// The groups whose difference isn't a sum.
    others: HashTable<usize>,
    /// The place of the pair that has a sum on one side, for each group and side.
    places: HashMap<(usize, usize, usize), usize>,
    /// The group that each pair joined.
    joined: Vec<usize>,
    /// How many pairs there were when each sum was added.
    marks: Vec<usize>,
}

struct Group {
    number: u128,
    /// The sum that the difference is, when it is one.
    sum: Option<usize>,
    /// The sum that is the opposite of the difference, when it is one.
    negated: Option<usize>,
    /// A sum that stands for the opposite of the difference, when several sums add it.
    opposite: Option<usize>,
    pairs: Vec<(usize, usize)>,
}

/// The sum without parts.
const ZERO: usize = 0;

impl Differences {
    /// The group that each pair joined, in order.
    pub(super) fn joined(&self) -> &[usize] {
        &self.joined
    }

    /// The pairs of a group. The left sum minus the right one is the same for all of them.
    pub(super) fn pairs(&self, group: usize) -> &[(usize, usize)] {
        &self.groups[group].pairs
    }

    /// Returns what stands for the opposite of the difference, when several sums add it.
    pub(super) fn opposite(&self, group: usize) -> Option<usize> {
        self.groups[group].opposite
    }

    /// Returns the place of the pair that has a sum on one side.
    pub(super) fn place(&self, group: usize, side: usize, sum: usize) -> Option<usize> {
        self.places.get(&(group, side, sum)).copied()
    }

    /// Adds the last sum with its pairs. Returns the groups that now need a sum that stands for the opposite of their
    /// difference.
    pub(super) fn add_last(&mut self, sums: &Interned<Sum>) -> Vec<usize> {
        let last = sums.len() - 1;
        let sum = &sums.keys()[last];
        let number = number_of(sum);
        let first = self.joined.len();

        self.marks.push(first);
        self.numbers.push(Some(number));
        self.by_number.insert(number, last);

        for (part, _) in sum {
            self.occurrences.entry(*part).or_default().push(last);
        }

        let Some(part) = self.rarest(sum.iter().map(|(part, _)| *part)) else {
            return Vec::new();
        };

        if let Some(other) = self.by_number.get(&number.wrapping_neg()).copied()
            && is_difference(sums, other, (ZERO, last))
        {
            let group = self.group_of(other);

            self.groups[group].negated = Some(last);
            self.by_sum.insert(last, group);
            self.join(group, (ZERO, last));
        }

        // In `last - a == b - c`, which is also `last + c == a + b`, one of the other sums has this part, too. So
        // comparing the last sum with those that have it finds all pairs.
        for index in 0..self.occurrences[&part].len() {
            let other = self.occurrences[&part][index];

            if other != last {
                self.add_difference(sums, last, other);
            }

            self.add_total(sums, last, other);
        }

        let mut shared = self.joined[first..].to_vec();

        shared.sort_unstable();
        shared.dedup();
        shared.retain(|group| self.groups[*group].opposite.is_none() && self.is_shared(*group));

        shared
    }

    /// Adds the last sum, which only stands for the opposite of a group's difference.
    pub(super) fn add_opposite(&mut self, group: usize) {
        self.groups[group].opposite = Some(self.numbers.len());
        self.marks.push(self.joined.len());
        self.numbers.push(None);
    }

    /// Removes all sums after the first ones, which are still there.
    pub(super) fn truncate(&mut self, sums: &Interned<Sum>, count: usize) {
        let Some(joined) = self.marks.get(count).copied() else {
            return;
        };

        for id in self.joined.drain(joined..).rev() {
            let group = &mut self.groups[id];

            let (left, right) = group.pairs.pop().expect("the group has the pair that joined it");

            self.places.remove(&(id, 0, left));
            self.places.remove(&(id, 1, right));

            group.opposite = group.opposite.filter(|opposite| *opposite < count);

            if let Some(negated) = group.negated.take_if(|negated| *negated >= count) {
                self.by_sum.remove(&negated);
            }

            if !group.pairs.is_empty() {
                continue;
            }

            if let Some(sum) = group.sum {
                self.by_sum.remove(&sum);
            } else {
                self.others
                    .find_entry(hash(group.number), |other| *other == id)
                    .expect("each group without a sum is in the table")
                    .remove();
            }

            self.groups.pop();
        }

        for (id, number) in self.numbers.drain(count..).enumerate() {
            let Some(number) = number else {
                continue;
            };

            self.by_number.remove(&number);

            for (part, _) in &sums.keys()[count + id] {
                self.occurrences.get_mut(part).expect("the sum has the part").pop();
            }
        }

        self.marks.truncate(count);
    }

    /// Whether several sums add the difference of a group.
    pub(super) fn is_shared(&self, group: usize) -> bool {
        let Group { sum, negated, pairs, .. } = &self.groups[group];

        // The sum itself is one of the pairs, and so is its opposite.
        sum.is_some() && pairs.len() > 2 + usize::from(negated.is_some())
    }

    /// Adds the pairs that follow from the difference of two sums.
    fn add_difference(&mut self, sums: &Interned<Sum>, last: usize, other: usize) {
        let results = [(last, other), (other, last)].map(|(left, right)| {
            let sum = self.difference_sum(sums, left, right);

            if let Some(sum) = sum {
                self.add_result(left, right, sum);
            }

            sum
        });

        if results != [None, None] {
            return;
        }

        let [last_number, other_number] = [last, other].map(|sum| self.number(sum));

        let number = last_number.wrapping_sub(other_number);

        let parts = difference(&sums.keys()[last], &sums.keys()[other]).map(|(part, _)| part);
        let part = self.rarest(parts).expect("different sums have a difference");

        for index in 0..self.occurrences[&part].len() {
            let sum = self.occurrences[&part][index];

            if let Some(lower) = self.by_number.get(&self.number(sum).wrapping_sub(number)).copied() {
                self.add_pairs(sums, [last, other, sum, lower]);
            }

            if let Some(higher) = self.by_number.get(&self.number(sum).wrapping_add(number)).copied() {
                self.add_pairs(sums, [last, other, higher, sum]);
            }
        }
    }

    /// Adds the pairs that follow from adding two sums.
    fn add_total(&mut self, sums: &Interned<Sum>, last: usize, other: usize) {
        let number = self.number(last).wrapping_add(self.number(other));

        if let Some(total) = self.by_number.get(&number).copied()
            && total != ZERO
            && is_difference(sums, last, (total, other))
        {
            self.add_result(total, last, other);
        }

        let negated = negated(&sums.keys()[other]);
        let parts = difference(&sums.keys()[last], &negated).map(|(part, _)| part);

        let Some(part) = self.rarest(parts) else {
            // Each sum and its opposite add up to zero like these two.
            for group in 0..self.groups.len() {
                if let Group { sum: Some(sum), negated: Some(negated), .. } = self.groups[group] {
                    self.add_pairs(sums, [last, sum, negated, other]);
                    self.add_pairs(sums, [last, negated, sum, other]);
                }
            }

            return;
        };

        for index in 0..self.occurrences[&part].len() {
            let sum = self.occurrences[&part][index];

            if let Some(rest) = self.by_number.get(&number.wrapping_sub(self.number(sum))).copied() {
                self.add_pairs(sums, [last, sum, rest, other]);
            }
        }
    }

    /// Adds the pairs of `total = left + right`.
    fn add_result(&mut self, total: usize, left: usize, right: usize) {
        for (sum, other) in [(left, right), (right, left)] {
            let group = self.group_of(sum);

            let pair = if self.groups[group].sum == Some(sum) {
                (total, other)
            } else {
                (other, total)
            };

            self.join(group, pair);
        }
    }

    /// Adds the pairs of `a - b == c - d`, unless they follow from the group of a sum.
    fn add_pairs(&mut self, sums: &Interned<Sum>, [a, b, c, d]: [usize; 4]) {
        let is_same = a == c || a == b;

        // Different sums can have one number.
        if is_same
            || !difference(&sums.keys()[a], &sums.keys()[b]).eq(difference(&sums.keys()[c], &sums.keys()[d]))
            || [(a, b), (b, a), (a, c), (c, a)]
                .into_iter()
                .any(|(left, right)| self.difference_sum(sums, left, right).is_some())
        {
            return;
        }

        for [first, second] in [[(a, b), (c, d)], [(a, c), (b, d)]] {
            let number = self.number(first.0).wrapping_sub(self.number(first.1));
            let is_opposite = number > number.wrapping_neg();

            // The opposite pair has the opposite difference, so one of the two stands for both.
            let number = number.min(number.wrapping_neg());

            let pairs = [first, second].map(|(left, right)| {
                if is_opposite {
                    (right, left)
                } else {
                    (left, right)
                }
            });

            let known = self.others.find(hash(number), |group| {
                let Group { number: other, pairs: known, .. } = &self.groups[*group];

                let [(left, right), (known_left, known_right)] = [pairs[0], known[0]];

                *other == number
                    && difference(&sums.keys()[left], &sums.keys()[right])
                        .eq(difference(&sums.keys()[known_left], &sums.keys()[known_right]))
            });

            let group = known.copied().unwrap_or_else(|| {
                let group = self.add_group(number, None);

                self.others
                    .insert_unique(hash(number), group, |group| hash(self.groups[*group].number));

                group
            });

            for pair in pairs {
                self.join(group, pair);
            }
        }
    }

    /// Returns the group of a sum, which starts with the sum itself.
    fn group_of(&mut self, sum: usize) -> usize {
        if let Some(group) = self.by_sum.get(&sum) {
            return *group;
        }

        let group = self.add_group(self.number(sum), Some(sum));

        self.by_sum.insert(sum, group);
        self.join(group, (sum, ZERO));

        group
    }

    fn add_group(&mut self, number: u128, sum: Option<usize>) -> usize {
        self.groups.push(Group {
            number,
            sum,
            negated: None,
            opposite: None,
            pairs: Vec::new(),
        });

        self.groups.len() - 1
    }

    fn join(&mut self, group: usize, (left, right): (usize, usize)) {
        let Entry::Vacant(place) = self.places.entry((group, 0, left)) else {
            return;
        };

        let pairs = &mut self.groups[group].pairs;

        place.insert(pairs.len());
        self.places.insert((group, 1, right), pairs.len());
        pairs.push((left, right));
        self.joined.push(group);
    }

    /// Returns the sum that is the difference of two others.
    fn difference_sum(&self, sums: &Interned<Sum>, left: usize, right: usize) -> Option<usize> {
        let number = self.number(left).wrapping_sub(self.number(right));
        let sum = *self.by_number.get(&number)?;

        is_difference(sums, sum, (left, right)).then_some(sum)
    }

    fn rarest(&self, parts: impl Iterator<Item = usize>) -> Option<usize> {
        parts.min_by_key(|part| self.occurrences[part].len())
    }

    fn number(&self, sum: usize) -> u128 {
        self.numbers[sum].expect("only sums with parts are compared")
    }
}

/// Whether a sum is the difference of two others.
fn is_difference(sums: &Interned<Sum>, sum: usize, (left, right): (usize, usize)) -> bool {
    let sum = sums.keys()[sum].iter().map(|(part, factor)| (*part, Cow::Borrowed(factor)));

    difference(&sums.keys()[left], &sums.keys()[right]).eq(sum)
}

fn negated(sum: &Sum) -> Sum {
    sum.iter().map(|(part, factor)| (*part, -factor)).collect()
}

/// Adds up a number for each part of a sum. Only the last 128 bits count, and they keep sums and differences. So sums
/// are found without calculating them.
fn number_of(sum: &Sum) -> u128 {
    sum.iter().fold(0, |number: u128, (part, factor)| {
        let value = part_number(*part).wrapping_mul(magnitude(factor));

        if factor.sign() == Sign::Minus {
            number.wrapping_sub(value)
        } else {
            number.wrapping_add(value)
        }
    })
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
    use super::{Differences, difference, number_of};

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

    /// Every two pairs with the same difference, in both directions.
    fn expected(sums: &Interned<Sum>) -> BTreeSet<[(usize, usize); 2]> {
        let mut pairs = BTreeMap::<Vec<(usize, BigInt)>, Vec<_>>::new();

        for left in 0..sums.len() {
            for right in (0..sums.len()).filter(|right| *right != left) {
                let difference = difference(&sums.keys()[left], &sums.keys()[right])
                    .map(|(part, factor)| (part, factor.into_owned()))
                    .collect();

                pairs.entry(difference).or_default().push((left, right));
            }
        }

        pairs.into_values().flat_map(|pairs| two_of(&pairs)).collect()
    }

    /// Every two pairs that a group says have the same difference. Two pairs of a sum's group say it about their left
    /// and their right sides, too.
    fn found(differences: &Differences) -> BTreeSet<[(usize, usize); 2]> {
        let groups = differences.groups.iter().flat_map(|group| {
            assert!(group.pairs.len() > 1, "a group has pairs to share its limits with");

            let sides = two_of(&group.pairs)
                .into_iter()
                .filter(|_| group.sum.is_some())
                .map(|[(left, right), (other_left, other_right)]| [(left, other_left), (right, other_right)])
                .filter(|[(left, other), _]| left != other);

            two_of(&group.pairs).into_iter().chain(sides).collect::<Vec<_>>()
        });

        groups
            .flat_map(|pairs| [pairs, pairs.map(|(left, right)| (right, left))])
            .flat_map(|[pair, other]| [[pair, other], [other, pair]])
            .collect()
    }

    fn two_of(pairs: &[(usize, usize)]) -> Vec<[(usize, usize); 2]> {
        let others = |pair: (usize, usize)| pairs.iter().filter(move |other| **other != pair);

        pairs
            .iter()
            .flat_map(|pair| others(*pair).map(|other| [*pair, *other]))
            .collect()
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

                    assert_eq!(found(&differences), expected(&sums));

                    differences.truncate(&sums, kept);
                    sums.truncate(kept);

                    assert_eq!(found(&differences), expected(&sums));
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
                        .map(|(part, factor)| number_of(&vec![(part, BigInt::from(factor))]));

                    assert_ne!(multiple, other);
                }
            }
        }
    }
}
