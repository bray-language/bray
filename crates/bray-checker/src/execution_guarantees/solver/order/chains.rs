use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, VecDeque};

use hashbrown::{HashMap, HashSet};
use num_bigint::BigInt;

use super::super::range::Range;
use super::heights::Heights;
use super::limits::{Limit, LimitByLevel};
use super::links::{LinkChange, Links};
use super::reach::{Side, Walk};
use super::terms::Term;
use super::ties::{TieMark, Ties};

/// The known limits between sums, with everything that chains of them say. Every limit that a chain gives a sum and
/// zero is calculated right away, because the ranges of the operations depend on them. The other chains are followed
/// when someone asks for them. The newest limits can be removed again.
#[derive(Clone)]
pub(super) struct Chains {
    /// The most by which each sum exceeds zero, and the most by which zero exceeds each sum.
    ends: [Vec<LimitByLevel>; 2],
    links: Links,
    /// Sums that links show to differ by a constant, so that a long run of them has one range. Only the sum that the
    /// others are tied to has a current range and current links.
    ties: Ties,
    /// Sums that links of any level show to differ by a constant. Unlike ties, they keep their own ranges and links.
    equal: Ties,
    /// Values for which the links hold, when these limits go on from other ones.
    heights: Option<Heights>,
    /// Which sums links connect, as a sum that each one leads to.
    parents: Vec<usize>,
    /// The level, the end and the sum of each range that got smaller.
    pending: BTreeSet<(usize, usize, usize)>,
    /// What the links say about the sums that a sum reaches in one direction, as far as questions needed it.
    routes: HashMap<(usize, usize), Walk>,
    changes: Vec<Change>,
}

/// What a limit replaced.
#[derive(Clone)]
enum Change {
    End(usize, usize, LimitByLevel),
    /// A new or smaller limit between two sums.
    Link([usize; 2], LinkChange),
    /// A sum that didn't lead to another one before.
    Parent(usize),
    Tie(usize, TieMark),
    Equal(usize, TieMark),
    /// A link that was taken away from the sum on one of its sides.
    Detached(usize, usize),
    /// A sum that something depends on, by the sum that it is tied to.
    Use(usize),
}

impl Chains {
    pub(super) fn new() -> Self {
        Self {
            ends: [Vec::new(), Vec::new()],
            links: Links::default(),
            ties: Ties::default(),
            equal: Ties::default(),
            heights: None,
            parents: Vec::new(),
            pending: BTreeSet::new(),
            routes: HashMap::new(),
            changes: Vec::new(),
        }
    }

    /// Goes on from other limits, which stay as they are.
    pub(super) fn after(other: &Self) -> Self {
        Self {
            changes: Vec::new(),
            heights: Some(Heights::of(&other.links)),
            ..other.clone()
        }
    }

    pub(super) fn add_sum(&mut self) {
        let mut zero = LimitByLevel::default();

        if self.parents.is_empty() {
            zero.tighten(0, Limit::new(BigInt::ZERO));
        }

        self.parents.push(self.parents.len());
        self.links.add_sum();
        self.ties.add_sum();
        self.equal.add_sum();

        for ends in &mut self.ends {
            ends.push(zero.clone());
        }
    }

    pub(super) const fn changes(&self) -> usize {
        self.changes.len()
    }

    /// Goes back to when there were this many changes and sums.
    pub(super) fn undo(&mut self, changes: usize, sums: usize) {
        for change in self.changes.drain(changes..).rev() {
            match change {
                Change::End(end, sum, old) => self.ends[end][sum] = old,
                Change::Link(_, change) => {
                    self.links.undo(change);
                    self.routes.clear();
                }
                Change::Parent(sum) => self.parents[sum] = sum,
                Change::Tie(sum, mark) => self.ties.undo_tie(sum, mark),
                Change::Equal(sum, mark) => self.equal.undo_tie(sum, mark),
                Change::Detached(link, side) => {
                    self.links.attach(link, side);

                    // The values of the sums can have changed without regard to this link.
                    if let Some(heights) = &mut self.heights {
                        let [left, right] = self.links.pair(link);

                        heights.add(left, right);
                    }
                }
                Change::Use(lead) => self.ties.undo_use(lead),
            }
        }

        self.pending.clear();
        self.parents.truncate(sums);
        self.links.truncate(sums);
        self.ties.truncate(sums);
        self.equal.truncate(sums);

        if let Some(heights) = &mut self.heights {
            heights.truncate(sums);
        }

        for ends in &mut self.ends {
            ends.truncate(sums);
        }
    }

    /// Adds that `left` exceeds `right` by at most `limit` from a level on. Returns whether that is a new link.
    pub(super) fn add(&mut self, left: usize, right: usize, level: usize, limit: &Limit) -> bool {
        if right == 0 {
            self.tighten(0, left, level, limit);

            return false;
        }

        if left == 0 {
            self.tighten(1, right, level, limit);

            return false;
        }

        let (left_lead, right_lead, moved) = self.between_leads(left, right, limit);

        // Sums that are tied have exactly this difference, so only a limit that contradicts it says something new.
        if left_lead == right_lead && left != right && !moved.is_impossible() {
            return false;
        }

        if !self.add_to_leads(left_lead, right_lead, level, &moved) {
            return false;
        }

        let (left_root, right_root) = (self.root(left), self.root(right));

        if left_root != right_root {
            let last = left_root.max(right_root);

            self.parents[last] = left_root.min(right_root);
            self.changes.push(Change::Parent(last));
        }

        true
    }

    fn add_to_leads(&mut self, left: usize, right: usize, level: usize, limit: &Limit) -> bool {
        let Some(change) = self.links.tighten(left, right, level, limit) else {
            return false;
        };

        if let Some(heights) = &mut self.heights {
            heights.add(left, right);
        }

        self.changes.push(Change::Link([left, right], change));
        self.routes.clear();

        if left == right {
            return true;
        }

        // What limits one of them limits the other one now, too.
        for (end, sum, through) in [(0, left, right), (1, right, left)] {
            // The range can't be borrowed while the other one changes.
            let ends = std::mem::take(&mut self.ends[end][through]);

            for (from, known) in ends.iter() {
                self.tighten_lead(end, sum, level.max(*from), &known.plus(limit));
            }

            self.ends[end][through] = ends;
        }

        true
    }

    /// Ties two sums together when the links between them show that they differ by a constant.
    pub(super) fn tie(&mut self, left: usize, right: usize) {
        let [left, right] = [left, right].map(|sum| self.ties.lead(sum));

        let (Some(limit), Some(back)) = (self.links.known_between(left, right), self.links.known_between(right, left))
        else {
            return;
        };

        if left == right || limit.plus(back) != Limit::new(BigInt::ZERO) {
            return;
        }

        let weight = |sum: usize| self.links.count(sum) + self.ties.members(sum).len();

        let (sum, lead, offset) = if weight(left) < weight(right) {
            (left, right, limit.offset.clone())
        } else {
            (right, left, -&limit.offset)
        };

        for (link, side) in self.links.detach(sum) {
            self.changes.push(Change::Detached(link, side));
        }

        self.changes.push(Change::Tie(sum, self.ties.tie(sum, lead, offset.clone())));
        self.routes.clear();
        self.make_equal(sum, lead, &offset);
        self.share_ends(sum, lead, &offset);
        self.share_links(sum, lead, &offset);
    }

    /// Returns what was added since there were this many changes. Each new or smaller limit is there with its two sides, and
    /// each sum that was tied to another one is there twice.
    pub(super) fn news(&self, changes: usize) -> impl Iterator<Item = [usize; 2]> {
        self.changes[changes..].iter().filter_map(|change| match change {
            Change::Link(pair, _) => Some(*pair),
            Change::Tie(sum, _) => Some([*sum; 2]),
            _ => None,
        })
    }

    /// Returns sums that the news say something about apart from their ranges, and finds those that differ by a constant. Two
    /// sums do when a chain leads from one to the other and back with nothing to spare. Only sums with a single value can
    /// also be equal without being found here. The limits of all levels count, so every level has to be settled.
    ///
    /// Each pair of sums with a new limit has one of these sums on its side, because its shortest chain goes through a new
    /// link and so through sums on both sides of it.
    pub(super) fn learned(&mut self, news: BTreeSet<[usize; 2]>) -> HashSet<usize> {
        let mut learned = HashSet::new();

        for [left, right] in news {
            if left == right {
                learned.insert(left);
            }

            let [left, right] = [left, right].map(|sum| self.ties.lead(sum));

            // The sum that was tied to the other one has its new limits from there.
            if left == right {
                continue;
            }

            let limit = self.link(left, right);

            // Like a longer chain, it then says nothing that the ranges don't say.
            if self.is_within_ranges(left, right, usize::MAX, &limit) {
                continue;
            }

            let side = Side::smaller(self, [left, right]);

            let equal = side.equal(self, &limit);

            if !equal.is_empty() {
                self.make_equal(left, right, &limit.offset);
            }

            for ([left, right], offset) in equal {
                self.make_equal(left, right, &offset);
            }

            learned.extend(side.sums());
        }

        learned
    }

    /// Records that a sum exceeds another one by exactly `offset`.
    fn make_equal(&mut self, sum: usize, other: usize, offset: &BigInt) {
        let ((sum, sum_offset), (other, other_offset)) = (self.equal.of(sum), self.equal.of(other));

        if sum == other {
            return;
        }

        let offset = offset + other_offset - sum_offset;

        let (sum, lead, offset) = if self.equal.members(sum).len() < self.equal.members(other).len() {
            (sum, other, offset)
        } else {
            (other, sum, -offset)
        };

        self.changes.push(Change::Equal(sum, self.equal.tie(sum, lead, offset)));
    }

    /// Sums that differ by a constant at any level.
    pub(super) const fn equal(&self) -> &Ties {
        &self.equal
    }

    /// Returns the sums that became equal to others, apart from a constant, since there were this many changes.
    pub(super) fn met(&self, changes: usize) -> impl Iterator<Item = usize> {
        let changed = self.changes[changes..].iter().filter_map(|change| match change {
            Change::Equal(sum, _) => Some(*sum),
            _ => None,
        });

        changed.flat_map(|sum| self.equal.members(sum)).copied()
    }

    /// Gives a sum and the one that it was tied to the smaller of their ranges.
    fn share_ends(&mut self, sum: usize, lead: usize, offset: &BigInt) {
        for (end, offset) in [(0, -offset), (1, offset.clone())] {
            let known = self.ends[end][sum].moved(&offset);

            for (level, limit) in known.iter() {
                self.pending.remove(&(*level, end, sum));
                self.tighten_lead(end, lead, *level, limit);
            }

            // The range of the sum can have become smaller, even when that of the other one didn't.
            self.pending
                .extend(self.ends[end][lead].iter().map(|(level, _)| (*level, end, sum)));
        }
    }

    /// Gives the sum that another one was tied to the links of that one. The links between the two only matter when
    /// they contradict the tie, which those that need the range of an operation can do.
    fn share_links(&mut self, sum: usize, lead: usize, offset: &BigInt) {
        for (side, offset) in [(0, -offset), (1, offset.clone())] {
            // The limits can't be borrowed while the other sum gets them.
            let links = self
                .links
                .of(side, sum)
                .map(|(other, limits)| {
                    if other == sum {
                        (lead, limits.clone())
                    } else {
                        (other, limits.moved(&offset))
                    }
                })
                .collect::<Vec<_>>();

            for (other, limits) in links {
                let (left, right) = if side == 0 {
                    (lead, other)
                } else {
                    (other, lead)
                };

                for (level, limit) in limits.iter() {
                    if left != right || limit.is_impossible() {
                        self.add_to_leads(left, right, *level, limit);
                    }
                }
            }
        }
    }

    /// Returns the sums that two sums are tied to, and what a limit between the two says about them.
    fn between_leads<'a>(&self, left: usize, right: usize, limit: &'a Limit) -> (usize, usize, Cow<'a, Limit>) {
        let ((left, left_offset), (right, right_offset)) = (self.ties.of(left), self.ties.of(right));

        let moved = if left_offset == right_offset {
            Cow::Borrowed(limit)
        } else {
            Cow::Owned(limit.moved(&(right_offset - left_offset)))
        };

        (left, right, moved)
    }

    pub(super) fn add_range(&mut self, sum: usize, level: usize, range: &Range) {
        if let Some(maximum) = &range.maximum {
            self.tighten(0, sum, level, &Limit::new(maximum.clone()));
        }

        if let Some(minimum) = &range.minimum {
            self.tighten(1, sum, level, &Limit::new(-minimum));
        }
    }

    pub(super) fn tighten(&mut self, end: usize, sum: usize, level: usize, limit: &Limit) {
        let (lead, offset) = self.ties.of(sum);

        if offset == BigInt::ZERO {
            self.tighten_lead(end, lead, level, limit);
        } else {
            self.tighten_lead(end, lead, level, &limit.moved(&-signed(end, offset)));
        }
    }

    fn tighten_lead(&mut self, end: usize, sum: usize, level: usize, limit: &Limit) {
        let known = &mut self.ends[end][sum];

        if known.is_within(level, limit) {
            return;
        }

        self.changes.push(Change::End(end, sum, known.clone()));
        known.tighten(level, limit.clone());
        self.pending.insert((level, end, sum));
    }

    /// Whether the ranges of two sums already say that `left` exceeds `right` by at most `limit` from a level on.
    /// Everything that a link says together with others then follows from the ranges, which can only get smaller.
    pub(super) fn is_within_ranges(&self, left: usize, right: usize, level: usize, limit: &Limit) -> bool {
        let (left, right, limit) = self.between_leads(left, right, limit);

        match (self.ends[0][left].at(level), self.ends[1][right].at(level)) {
            (Some(left), Some(right)) => left.plus(right) <= *limit,
            _ => false,
        }
    }

    pub(super) fn next_level(&self) -> Option<usize> {
        self.pending.first().map(|(level, ..)| *level)
    }

    /// Follows the links from every sum whose range got smaller on a level. Returns the ends and the sums whose range
    /// got smaller by that, or `None` when a sum would have to be less than itself. The range of each sum that is tied
    /// to these ones got smaller, too.
    pub(super) fn settle(&mut self, level: usize) -> Option<BTreeSet<(usize, usize)>> {
        let mut changed = BTreeSet::new();

        for end in [0, 1] {
            let mut rounds = 0;

            // Sums mostly depend on the ones just before them. Going through them forwards and then backwards follows a
            // long chain of them in one round, whatever its direction is.
            while self.next_pending(level, end, None, false).is_some() {
                // A chain without a sum that occurs twice is shorter.
                if rounds > self.parents.len() {
                    return None;
                }

                let mut last = None;

                while let Some(sum) = self.next_pending(level, end, last, rounds % 2 == 1) {
                    self.pending.remove(&(level, end, sum));
                    last = Some(sum);

                    // The sum that it is tied to has the links.
                    if self.ties.lead(sum) != sum {
                        changed.insert((end, sum));

                        continue;
                    }

                    let limit = self.ends[end][sum]
                        .at(level)
                        .cloned()
                        .expect("a range that got smaller has an end");

                    let conflict = self.ends[1 - end][sum]
                        .iter()
                        .find(|(_, other)| limit.plus(other).is_impossible());

                    // A higher level calculates its ranges again before it decides that they contradict the limit.
                    match conflict {
                        Some((from, _)) if *from <= level => return None,
                        Some((from, _)) => {
                            self.pending.insert((*from, end, sum));
                        }
                        None => {}
                    }

                    // The links can't be borrowed while the ends that they lead to change.
                    let links = std::mem::take(&mut self.links);

                    for (other, link) in links.of(1 - end, sum) {
                        for (from, link) in link.iter() {
                            self.tighten_lead(end, other, level.max(*from), &limit.plus(link));
                        }
                    }

                    self.links = links;

                    changed.insert((end, sum));
                }

                rounds += 1;
            }
        }

        Some(changed)
    }

    /// The next sum whose range got smaller, in ascending or in descending order.
    fn next_pending(&self, level: usize, end: usize, last: Option<usize>, is_descending: bool) -> Option<usize> {
        let (first, next) = ((level, end, 0), (level, end + 1, 0));

        let found = match (last, is_descending) {
            (None, false) => self.pending.range(first..next).next(),
            (None, true) => self.pending.range(first..next).next_back(),
            (Some(last), false) => self.pending.range((level, end, last + 1)..next).next(),
            (Some(last), true) => self.pending.range(first..(level, end, last)).next_back(),
        };

        found.map(|(_, _, sum)| *sum)
    }

    /// The limit of a link that there is.
    pub(super) fn link(&self, left: usize, right: usize) -> Limit {
        let ((left, left_offset), (right, right_offset)) = (self.ties.of(left), self.ties.of(right));

        let offset = left_offset - right_offset;

        if left == right {
            return Limit::new(offset);
        }

        self.links.between(left, right).expect("the link was added").moved(&offset)
    }

    /// The most by which a sum exceeds zero, or by which zero exceeds it.
    pub(super) fn end(&self, end: usize, sum: usize) -> Cow<'_, LimitByLevel> {
        let (lead, offset) = self.ties.of(sum);

        let limits = &self.ends[end][lead];

        if offset == BigInt::ZERO {
            Cow::Borrowed(limits)
        } else {
            Cow::Owned(limits.moved(&signed(end, offset)))
        }
    }

    /// Says that the range of a sum or its links matter to others.
    pub(super) fn add_use(&mut self, sum: usize) {
        let lead = self.ties.add_use(sum);

        self.changes.push(Change::Use(lead));
    }

    pub(super) const fn links(&self) -> &Links {
        &self.links
    }

    pub(super) const fn ties(&self) -> &Ties {
        &self.ties
    }

    /// Whether no chain of links leads back to its start with less than it began with. Only links that go on from other
    /// ones are checked.
    pub(super) fn is_possible(&mut self) -> bool {
        self.heights.as_mut().is_none_or(|heights| heights.exist(&self.links))
    }

    /// Returns the sums that links connect a sum with in one direction without going through `avoided`, and the sum
    /// itself. The sums that are tied to these ones belong to them.
    pub(super) fn connected(&self, side: usize, sum: usize, avoided: usize) -> HashSet<usize> {
        let [sum, avoided] = [sum, avoided].map(|sum| self.ties.lead(sum));

        let mut found = HashSet::from([sum]);
        let mut pending = vec![sum];

        while let Some(sum) = pending.pop() {
            for (other, _) in self.links.of(side, sum) {
                if other != avoided && found.insert(other) {
                    pending.push(other);
                }
            }
        }

        found
    }

    /// Returns sums that links connect a sum with in one direction, as far as no other one of them lies between. Each
    /// comes with the limit that the links give the two. `find` chooses one of the sums that are tied to another one.
    pub(super) fn nearest(
        &self,
        side: usize,
        start: usize,
        find: impl Fn(usize) -> Option<usize>,
    ) -> Vec<(usize, Limit)> {
        let (lead, offset) = self.ties.of(start);

        let mut reached = HashMap::<_, _>::from([(lead, Limit::new(BigInt::ZERO))]);
        let mut pending = VecDeque::from([lead]);
        let mut nearest = BTreeMap::new();

        while let Some(sum) = pending.pop_front() {
            let limit = reached[&sum].clone();

            if let Some(found) = find(sum) {
                let difference = signed(side, &offset - self.ties.of(found).1);

                nearest.insert(sum, (found, limit.moved(&difference)));

                continue;
            }

            for (other, link) in self.links.last(side, sum) {
                let candidate = limit.plus(link);

                if reached.get(&other).is_none_or(|known| candidate < *known) {
                    reached.insert(other, candidate);
                    pending.push_back(other);
                }
            }
        }

        nearest.into_values().collect()
    }

    /// Whether `left` can exceed `right` by at most `limit`, as far as the links back say.
    pub(super) fn allows(&mut self, left: usize, right: usize, limit: &Limit) -> bool {
        if left == right {
            return !limit.is_impossible();
        }

        self.linked(right, left).is_none_or(|back| !back.plus(limit).is_impossible())
    }

    /// The most by which `left` exceeds `right`.
    pub(super) fn between(&mut self, left: usize, right: usize) -> Option<Limit> {
        let through_zero = match (self.end(0, left).last(), self.end(1, right).last()) {
            (Some(left), Some(right)) => Some(left.plus(right)),
            _ => None,
        };

        let linked = self.linked(left, right);

        match (through_zero, linked) {
            (Some(through_zero), Some(linked)) => Some(through_zero.min(linked)),
            (through_zero, linked) => through_zero.or(linked),
        }
    }

    /// The most by which `left` exceeds `right`, as far as chains that avoid zero say.
    pub(super) fn linked(&mut self, left: usize, right: usize) -> Option<Limit> {
        let ((left_lead, left_offset), (right_lead, right_offset)) = (self.ties.of(left), self.ties.of(right));

        let offset = left_offset - right_offset;

        // A real number that is tied to another one isn't NaN, so it also equals itself.
        if left_lead == right_lead && (left != right || self.ties.members(left_lead).len() > 1) {
            return Some(Limit::new(offset));
        }

        let limit = self.linked_leads(left_lead, right_lead)?;

        Some(limit.moved(&offset))
    }

    fn linked_leads(&mut self, left: usize, right: usize) -> Option<Limit> {
        if !self.links.has(0, left) || !self.links.has(1, right) || self.root(left) != self.root(right) {
            return None;
        }

        let keys = [(left, 0), (right, 1)];

        let [mut walk, mut other] = keys.map(|key| {
            let walk = self.routes.remove(&key);

            (key, walk.unwrap_or_else(|| Walk::new(key.0, key.1)))
        });

        // Often many sums are linked with one of the two and few with the other one, whose walk ends soon.
        while walk.1.follow_next(&self.links, other.0.0, |_, _| true) {
            std::mem::swap(&mut walk, &mut other);
        }

        let limit = walk.1.limits().get(&other.0.0).cloned();

        // What the other walk found so far spares later questions the work.
        self.routes.extend([walk, other]);

        limit
    }

    /// The range of a term from a level on.
    pub(super) fn range(&self, term: &Term, level: usize) -> Range {
        let (lead, offset) = self.ties.of(term.sum);

        let [maximum, minimum] = [0, 1].map(|end| self.ends[end][lead].at(level));

        let constant = &term.constant + offset;

        Range {
            minimum: minimum.map(|limit| &constant - &limit.offset),
            maximum: maximum.map(|limit| &limit.offset + &constant),
        }
    }

    pub(super) fn root(&self, mut sum: usize) -> usize {
        while self.parents[sum] != sum {
            sum = self.parents[sum];
        }

        sum
    }
}

/// By how much an end of a range moves when the range moves by `offset`.
fn signed(end: usize, offset: BigInt) -> BigInt {
    if end == 0 {
        offset
    } else {
        -offset
    }
}

#[cfg(test)]
mod tests {
    use hashbrown::HashMap;
    use num_bigint::BigInt;

    use super::super::super::range::Range;
    use super::{Chains, Limit, Term};

    const SUMS: usize = 7;

    /// A small number that looks random.
    fn next(state: &mut u64, choices: u64) -> usize {
        *state = state.wrapping_mul(0x5851_f42d_4c95_7f2d).wrapping_add(1);

        usize::try_from((*state >> 33) % choices).expect("the number is small")
    }

    /// Adds links that hold for some numbers, so that they never contradict each other. Half of them leave no room. Checks
    /// that the sums that learned something are on one side of each pair with a new limit.
    fn add_links(chains: &mut Chains, count: usize, state: &mut u64) {
        let before = chains.changes();
        let known = limits(chains);

        for _ in 0..count {
            let [left, right] = [(); 2].map(|()| 1 + next(state, SUMS as u64));

            let (level, room) = (next(state, 2), next(state, 4).saturating_sub(1));

            if left == right {
                continue;
            }

            let value = |sum: usize| BigInt::from(sum * sum % 5);

            chains.add(left, right, level, &Limit::new(value(left) - value(right) + room));
            chains.tie(left, right);
        }

        for level in 0..2 {
            assert!(chains.settle(level).is_some(), "the links hold for some numbers");
        }

        let learned = chains.learned(chains.news(before).collect());

        for ((pair, known), (_, limit)) in known.iter().zip(limits(chains)) {
            let is_found = pair
                .iter()
                .any(|sum| chains.ties().path(*sum).any(|sum| learned.contains(&sum)));

            // Smaller ranges say more about every pair of sums.
            let is_range = limit
                .as_ref()
                .is_some_and(|limit| chains.is_within_ranges(pair[0], pair[1], usize::MAX, limit));

            assert!(is_found || *known == limit || is_range, "{pair:?}: {known:?} and {limit:?}");
        }
    }

    /// Checks that the walks find the same limits as trying each sum as a stop between each two others.
    fn assert_walks_find_every_chain(chains: &mut Chains) {
        let mut shortest = (1..=SUMS)
            .flat_map(|sum| {
                chains
                    .links()
                    .last(0, sum)
                    .map(move |(other, limit)| ((sum, other), limit.clone()))
            })
            .collect::<HashMap<_, _>>();

        for stop in 1..=SUMS {
            for left in 1..=SUMS {
                for right in 1..=SUMS {
                    let (Some(start), Some(end)) = (shortest.get(&(left, stop)), shortest.get(&(stop, right))) else {
                        continue;
                    };

                    let limit = start.plus(end);

                    if shortest.get(&(left, right)).is_none_or(|known| limit < *known) {
                        shortest.insert((left, right), limit);
                    }
                }
            }
        }

        // The questions share the walks, so later ones go on with what earlier ones found.
        for left in 1..=SUMS {
            for right in 1..=SUMS {
                if left != right && [left, right].iter().all(|sum| chains.ties().lead(*sum) == *sum) {
                    assert_eq!(chains.linked(left, right), shortest.get(&(left, right)).cloned());
                }
            }
        }
    }

    /// The limit between each two sums.
    fn limits(chains: &mut Chains) -> Vec<([usize; 2], Option<Limit>)> {
        let pairs = (1..=SUMS).flat_map(|left| (1..=SUMS).map(move |right| [left, right]));

        pairs
            .filter(|[left, right]| left != right)
            .map(|[left, right]| ([left, right], chains.between(left, right)))
            .collect()
    }

    #[test]
    fn sums_that_differ_by_a_constant_are_found() {
        for seed in 0..500 {
            let mut state = seed;
            let mut chains = Chains::new();

            for sum in 0..=SUMS {
                chains.add_sum();

                // Sums with and without a range have the same rules.
                if sum % 2 == 1 {
                    chains.add_range(sum, 0, &Range::new(BigInt::from(0), BigInt::from(5)));
                }
            }

            let check = |chains: &mut Chains| {
                assert_walks_find_every_chain(chains);

                for ([left, right], limit) in limits(chains) {
                    let expected = match (limit, chains.between(right, left)) {
                        (Some(limit), Some(back)) if limit.plus(&back) == Limit::new(BigInt::ZERO) => {
                            Some(limit.offset)
                        }
                        _ => None,
                    };

                    let ((sum, offset), (other, other_offset)) = (chains.equal().of(left), chains.equal().of(right));

                    let found = (sum == other).then(|| offset - other_offset);

                    let is_fixed = [left, right].into_iter().all(|sum| {
                        let range = chains.range(&Term { sum, constant: BigInt::ZERO }, usize::MAX);

                        range.minimum.is_some() && range.minimum == range.maximum
                    });

                    assert!(
                        found == expected || is_fixed,
                        "{seed}: {left} and {right}, {found:?}, {expected:?}"
                    );
                }
            };

            add_links(&mut chains, 5, &mut state);
            check(&mut chains);

            let before = chains.changes();

            add_links(&mut chains, 4, &mut state);
            check(&mut chains);

            chains.undo(before, SUMS + 1);
            check(&mut chains);

            add_links(&mut chains, 6, &mut state);
            check(&mut chains);
        }
    }
}
