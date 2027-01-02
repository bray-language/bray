use std::collections::{BTreeMap, BTreeSet};

use bray_bound_tree::BoundOperator;
use bray_symbols::{ConstantValueKind, RealConstantBits};
use hashbrown::{HashMap, HashSet};
use num_bigint::{BigInt, Sign};

use super::super::super::super::ExecutionConditionKind as K;
use super::super::super::range::{Range, operation_range};
use super::super::chains::Chains;
use super::super::limits::{Comparison, Limit, LimitByLevel};
use super::super::terms::{Part, Term, Terms};

/// The known limits between sums, and everything that follows from them level by level. A new limit only calculates
/// what it changes, and the newest limits can be removed again.
pub(in crate::execution_guarantees::solver) struct Limits {
    /// The known comparisons and the ranges.
    pub(super) known: Chains,
    /// The known limits together with those of the same value added to both sides of a comparison or subtracted from
    /// both, when there are pairs of sums for that.
    pub(super) shifted: Option<Chains>,
    /// The operations and sums that each sum is a part of.
    users: Vec<Vec<usize>>,
    /// The operations with a calculated range.
    calculated: HashSet<usize>,
    /// The level and the sum of each operation whose range has to be calculated again.
    outdated: BTreeSet<(usize, usize)>,
    /// The pairs that each sum is a part of, with their group.
    pub(super) pairs: Vec<Vec<(usize, usize, usize)>>,
    /// The smallest limit of any pair of a group, and of any pair with the opposite difference.
    pub(super) least: HashMap<usize, [LimitByLevel; 2]>,
    /// The level, the group and the direction of the limits that pairs of a group have to get, with the first pair.
    pub(super) unshared: BTreeMap<(usize, usize, bool), usize>,
    /// The real numbers in order, with their sums.
    numbers: BTreeSet<(RealPosition, usize)>,
    /// How many pairs of groups with other ones were looked at.
    pub(super) joined: usize,
    /// The sums whose range got smaller since the last question about it.
    pub(super) narrowed: BTreeSet<usize>,
    /// The known links that are new since then.
    pub(super) linked: Vec<(usize, usize)>,
    /// Whether there are new links since then.
    pub(super) is_linked: bool,
    /// Sums that the new links say something about. Each sum stands for those that are tied to it.
    pub(super) touched: HashSet<usize>,
    /// The sums that differ by a constant from more sums than at the last question.
    pub(super) met: HashSet<usize>,
    pub(super) changes: Vec<Change>,
    /// Outlives the limits, because it doesn't depend on them. The same ranges come up at most points of a body.
    ranges: HashMap<(BoundOperator, Vec<Range>), Option<Range>>,
    #[cfg(test)]
    calculations: usize,
    #[cfg(test)]
    pub(super) comparisons: usize,
}

/// What new facts say together with the known ones.
#[derive(Clone, Copy, Eq, PartialEq)]
pub(in crate::execution_guarantees::solver) enum Learned {
    Possible,
    Impossible,
    /// An operation has no result anymore, as when a divisor can only be zero. What its range said is still there, so
    /// only new limits are right.
    Outdated,
}

/// What the limits consisted of.
#[derive(Clone, Copy)]
pub(in crate::execution_guarantees::solver) struct LimitsMark {
    sums: usize,
    joined: usize,
    changes: usize,
    known: usize,
    shifted: Option<usize>,
}

pub(super) enum Change {
    User(usize),
    Calculated(usize),
    Pair(usize),
    Group(usize),
    Least(usize, bool, LimitByLevel),
    Number((RealPosition, usize)),
}

/// The length of a real number's encoding and its place in the order of these numbers.
type RealPosition = (usize, BigInt);

impl Limits {
    pub(in crate::execution_guarantees::solver) fn new() -> Self {
        Self {
            known: Chains::new(),
            shifted: None,
            users: Vec::new(),
            calculated: HashSet::new(),
            outdated: BTreeSet::new(),
            pairs: Vec::new(),
            least: HashMap::new(),
            unshared: BTreeMap::new(),
            numbers: BTreeSet::new(),
            joined: 0,
            narrowed: BTreeSet::new(),
            linked: Vec::new(),
            is_linked: false,
            touched: HashSet::new(),
            met: HashSet::new(),
            changes: Vec::new(),
            ranges: HashMap::new(),
            #[cfg(test)]
            calculations: 0,
            #[cfg(test)]
            comparisons: 0,
        }
    }

    /// Returns how often the range of an operation was calculated.
    #[cfg(test)]
    pub(in crate::execution_guarantees::solver) const fn calculations(&self) -> usize {
        self.calculations
    }

    /// Returns how often the links between a pair of sums were followed.
    #[cfg(test)]
    pub(in crate::execution_guarantees::solver) const fn comparisons(&self) -> usize {
        self.comparisons
    }

    pub(in crate::execution_guarantees::solver) fn mark(&self) -> LimitsMark {
        LimitsMark {
            sums: self.users.len(),
            joined: self.joined,
            changes: self.changes.len(),
            known: self.known.changes(),
            shifted: self.shifted.as_ref().map(Chains::changes),
        }
    }

    pub(in crate::execution_guarantees::solver) fn undo(&mut self, mark: LimitsMark) {
        for change in self.changes.drain(mark.changes..).rev() {
            match change {
                Change::User(sum) => {
                    self.users[sum].pop();
                }
                Change::Calculated(sum) => {
                    self.calculated.remove(&sum);
                }
                Change::Pair(sum) => {
                    self.pairs[sum].pop();
                }
                Change::Group(group) => {
                    self.least.remove(&group);
                }
                Change::Least(group, is_opposite, old) => {
                    self.least.get_mut(&group).expect("the group was there before")[usize::from(is_opposite)] = old;
                }
                Change::Number(number) => {
                    self.numbers.remove(&number);
                }
            }
        }

        self.known.undo(mark.known, mark.sums);

        match (&mut self.shifted, mark.shifted) {
            (Some(shifted), Some(changes)) => shifted.undo(changes, mark.sums),
            (shifted, _) => *shifted = None,
        }

        self.users.truncate(mark.sums);
        self.pairs.truncate(mark.sums);
        self.joined = mark.joined;
        self.outdated.clear();
        self.unshared.clear();
        self.narrowed.clear();
        self.is_linked = false;
        self.touched.clear();
        self.met.clear();
    }

    /// Adds new sums and facts with everything that follows from them.
    pub(in crate::execution_guarantees::solver) fn learn<'a>(
        &mut self,
        terms: &Terms,
        facts: impl Iterator<Item = (&'a Comparison, bool)>,
    ) -> Learned {
        self.narrowed.clear();
        self.linked.clear();
        self.is_linked = false;
        self.touched.clear();
        self.met.clear();

        let before = self.mark();
        let first = self.users.len();

        for sum in first..terms.sums.len() {
            self.add_sum(terms, sum);
        }

        for (comparison, holds) in facts {
            let Some((left, right, limit)) = comparison.fact(holds) else {
                continue;
            };

            if !self.add(left, right, &limit) {
                return Learned::Impossible;
            }

            // Neither side of a comparison that holds is NaN, so each one equals itself.
            if !comparison.is_integer() {
                for side in [left, right] {
                    self.link(side, side, &Limit::new(BigInt::ZERO));
                }
            }
        }

        self.compare_pairs(terms, first);

        let learned = self.settle(terms);

        if learned != Learned::Possible || !self.is_linked {
            return learned;
        }

        if !self.shifted.as_mut().is_none_or(Chains::is_possible) {
            return Learned::Impossible;
        }

        // The first pair of sums lets the combined limits go on from the known ones, with what these just learned.
        let (known, combined) = match (&self.shifted, before.shifted) {
            (Some(_), Some(shifted)) => (None, shifted),
            (Some(_), None) => (Some(before.known), 0),
            (None, _) => (None, before.known),
        };

        let known = known.into_iter().flat_map(|changes| self.known.news(changes));
        let news = known.chain(self.combined().news(combined)).collect();

        self.touched = self.combined_mut().learned(news);
        self.met = self.combined().met(combined).collect();

        Learned::Possible
    }

    fn add_sum(&mut self, terms: &Terms, id: usize) {
        self.known.add_sum();
        self.users.push(Vec::new());
        self.pairs.push(Vec::new());

        if let Some(shifted) = &mut self.shifted {
            shifted.add_sum();
        }

        let sum = &terms.sums.keys()[id];

        if let [(part, factor)] = sum.as_slice()
            && *factor == BigInt::from(1)
        {
            match &terms.parts.keys()[*part] {
                Part::Value(value) => {
                    if let Some(range) = &terms.ranges[*part] {
                        self.known.add_range(id, 0, range);
                    }

                    if let K::Literal(literal) = value.kind() {
                        self.add_number(literal.kind(), id);
                    }

                    return;
                }
                Part::Operation(_, operands) => {
                    for operand in operands {
                        self.add_user(operand.sum, id);
                    }
                }
                Part::Opposite(_) => return,
            }
        } else {
            for (part, _) in sum {
                self.add_user(terms.single(*part), id);
            }
        }

        if terms.levels[id] > 0 {
            self.outdated.insert((terms.levels[id], id));
        }
    }

    fn add_user(&mut self, sum: usize, user: usize) {
        self.add_use(sum);
        self.users[sum].push(user);
        self.changes.push(Change::User(sum));
    }

    /// Lets a change of a sum's range find what depends on it. That happens once, before the first user or pair is
    /// added.
    pub(super) fn add_use(&mut self, sum: usize) {
        if self.users[sum].is_empty() && self.pairs[sum].is_empty() {
            self.known.add_use(sum);

            if let Some(shifted) = &mut self.shifted {
                shifted.add_use(sum);
            }
        }
    }

    /// Relates a real number to its neighbors. Chains relate it to the numbers that aren't next to it.
    fn add_number(&mut self, number: &ConstantValueKind, sum: usize) {
        let ConstantValueKind::Real(bits) = number else {
            return;
        };

        // NaN doesn't equal itself.
        if crate::constant::fold_binary(BoundOperator::Equal, number, number, 0) != Ok(ConstantValueKind::Boolean(true))
        {
            return;
        }

        let number = (real_position(*bits), sum);
        let lower = self.numbers.range(..&number).next_back().cloned();
        let higher = self.numbers.range(&number..).next().cloned();

        for (lower, higher) in [
            (lower, Some(number.clone())),
            (Some(number.clone()), higher),
        ] {
            // The length says which type the numbers have.
            if let (Some((lower, left)), Some((higher, right))) = (lower, higher)
                && lower.0 == higher.0
            {
                let inclusive = lower == higher;

                self.link(left, right, &Limit { offset: BigInt::ZERO, inclusive });

                if inclusive {
                    self.link(right, left, &Limit::new(BigInt::ZERO));
                }
            }
        }

        self.changes.push(Change::Number(number.clone()));
        self.numbers.insert(number);
    }

    /// Adds a known limit, unless the links rule it out.
    fn add(&mut self, left: usize, right: usize, limit: &Limit) -> bool {
        let is_possible = left == 0 || right == 0 || self.known.allows(left, right, limit);

        if is_possible {
            self.link(left, right, limit);
        }

        is_possible
    }

    fn link(&mut self, left: usize, right: usize, limit: &Limit) {
        if self.known.add(left, right, 0, limit) {
            self.linked.push((left, right));
            self.is_linked = true;
        }

        if let Some(shifted) = &mut self.shifted
            && shifted.add(left, right, 0, limit)
        {
            self.is_linked = true;
        }
    }

    /// Goes through the levels on which something changed.
    fn settle(&mut self, terms: &Terms) -> Learned {
        loop {
            let level = [
                self.outdated.first().map(|(level, _)| *level),
                self.known.next_level(),
                self.unshared.first_key_value().map(|((level, ..), _)| *level),
                self.shifted.as_ref().and_then(Chains::next_level),
            ];

            let Some(level) = level.into_iter().flatten().min() else {
                return Learned::Possible;
            };

            while let Some((_, id)) = pop_level(&mut self.outdated, |(first, _)| *first == level) {
                #[cfg(test)]
                {
                    self.calculations += 1;
                }

                match self.range_of_parts(terms, id, level - 1) {
                    Some(range) => {
                        self.known.add_range(id, level, &range);

                        if self.calculated.insert(id) {
                            self.changes.push(Change::Calculated(id));
                        }
                    }
                    None if self.calculated.contains(&id) => return Learned::Outdated,
                    None => {}
                }
            }

            let mut changed = self.known.settle(level);

            if self.shifted.is_some() {
                changed = changed.and_then(|changed| self.shift(terms, level, &changed));
            }

            let Some(changed) = changed else {
                return Learned::Impossible;
            };

            // The other fields change while these limits stay borrowed.
            let ties = self.shifted.as_ref().unwrap_or(&self.known).ties();

            for (_, sum) in changed {
                self.narrowed.insert(sum);

                for user in ties.used(sum).iter().flat_map(|sum| &self.users[*sum]) {
                    if terms.levels[*user] > level {
                        self.outdated.insert((terms.levels[*user], *user));
                    }
                }
            }
        }
    }

    fn range_of_parts(&mut self, terms: &Terms, id: usize, level: usize) -> Option<Range> {
        let sum = &terms.sums.keys()[id];
        let limits = self.combined();

        if let [(part, factor)] = sum.as_slice()
            && *factor == BigInt::from(1)
            && let Part::Operation(operator, operands) = &terms.parts.keys()[*part]
        {
            let operands = operands.iter().map(|operand| limits.range(operand, level)).collect::<Vec<_>>();

            return self
                .ranges
                .entry((*operator, operands))
                .or_insert_with_key(|(operator, operands)| operation_range(*operator, operands))
                .clone();
        }

        let mut range = Range {
            minimum: Some(BigInt::ZERO),
            maximum: Some(BigInt::ZERO),
        };

        for (part, factor) in sum {
            let mut part = limits.range(&Term { sum: terms.single(*part), constant: BigInt::ZERO }, level);

            if *factor < BigInt::ZERO {
                std::mem::swap(&mut part.minimum, &mut part.maximum);
            }

            range.minimum = range.minimum.zip(part.minimum).map(|(sum, value)| sum + value * factor);
            range.maximum = range.maximum.zip(part.maximum).map(|(sum, value)| sum + value * factor);
        }

        Some(range)
    }
}

/// Takes the first entry when it belongs to the level that is next.
fn pop_level<T: Ord>(entries: &mut BTreeSet<T>, is_next: impl Fn(&T) -> bool) -> Option<T> {
    if entries.first().is_some_and(is_next) {
        entries.pop_first()
    } else {
        None
    }
}

/// `0.0` and `-0.0` share a position.
fn real_position(number: RealConstantBits) -> RealPosition {
    let mut bytes = number.to_be_bytes();
    let is_negative = bytes[0] >= 1 << 7;

    bytes[0] &= !(1 << 7);

    // Without the sign, the encoding of a larger number is a larger integer.
    (
        bytes.len(),
        BigInt::from_bytes_be(
            if is_negative {
                Sign::Minus
            } else {
                Sign::Plus
            },
            &bytes,
        ),
    )
}
