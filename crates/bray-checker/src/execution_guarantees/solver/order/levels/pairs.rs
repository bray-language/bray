use std::collections::BTreeSet;

use hashbrown::{HashMap, HashSet};

use super::super::chains::Chains;
use super::super::limits::Limit;
use super::super::terms::Terms;
use super::model::{Change, Limits};

impl Limits {
    /// Finds what the known limits say about the pairs of sums with the same difference. The sums from `first` on are
    /// new.
    pub(super) fn compare_pairs(&mut self, terms: &Terms, first: usize) {
        let (joined, groups) = (self.joined, terms.differences.joined());

        if self.shifted.is_none() && !groups.is_empty() {
            self.shifted = Some(Chains::after(&self.known));
        }

        self.joined = groups.len();

        // How many pairs are new in each group.
        let mut new = HashMap::<_, usize>::new();

        for group in &groups[joined..] {
            *new.entry(*group).or_default() += 1;
        }

        for group in &groups[joined..] {
            let Some(count) = new.remove(group) else {
                continue;
            };

            let pairs = terms.differences.pairs(*group);
            let known = pairs.len() - count;

            if known == 0 {
                self.least.insert(*group, Default::default());
                self.changes.push(Change::Group(*group));
            }

            for (left, right) in pairs[known..].iter().copied() {
                for sum in [left, right] {
                    self.add_use(sum);
                    self.pairs[sum].push((*group, left, right));
                    self.changes.push(Change::Pair(sum));
                }

                for is_opposite in [false, true] {
                    self.compare_pair((*group, left, right), is_opposite);
                }

                if terms.differences.is_shared(*group) {
                    self.share_links(terms, *group, [left, right]);
                }
            }

            if let Some(opposite) = terms.differences.opposite(*group) {
                // The older pairs have no links to it when it is new.
                let first = if opposite < first {
                    known
                } else {
                    0
                };

                for pair in &pairs[first..] {
                    self.link_opposite(opposite, *pair);
                }
            }

            // The new pairs also get what the older ones said.
            for is_opposite in [false, true] {
                for (level, _) in self.least[group][usize::from(is_opposite)].iter() {
                    let first = self.unshared.entry((*level, *group, is_opposite)).or_insert(known);

                    *first = known.min(*first);
                }
            }
        }

        let linked = std::mem::take(&mut self.linked);

        if !groups.is_empty() {
            for (left, right) in &linked {
                self.compare_linked(terms, *left, *right);
            }
        }

        for (left, right) in linked {
            self.known.tie(left, right);

            if let Some(shifted) = &mut self.shifted {
                shifted.tie(left, right);
            }
        }
    }

    /// Finds what a new link says about the pairs that a chain connects through it.
    fn compare_linked(&mut self, terms: &Terms, left: usize, right: usize) {
        let (limited, limiting) = (self.known.connected(1, left, right), self.known.connected(0, right, left));

        let ties = self.known.ties();

        // Both sides of such a pair are connected, so the side with fewer sums finds them all.
        let used = |leads: &HashSet<usize>| leads.iter().flat_map(|lead| ties.used(*lead)).copied().collect::<Vec<_>>();
        let count = |leads: &HashSet<usize>| leads.iter().map(|lead| ties.used(*lead).len()).sum::<usize>();

        // The pairs can't be borrowed while they get limits.
        let (sums, others, is_limiting) = if count(&limiting) < count(&limited) {
            (used(&limiting), limited, true)
        } else {
            (used(&limited), limiting, false)
        };

        let mut shared = BTreeSet::new();

        for sum in sums {
            for index in 0..self.pairs[sum].len() {
                let pair = self.pairs[sum][index];

                if terms.differences.is_shared(pair.0) {
                    shared.insert((pair.0, usize::from(sum != pair.1)));
                }

                let is_opposite = (sum != pair.1) != is_limiting;

                let (left, right) = directed((pair.1, pair.2), is_opposite);

                let other = if is_limiting {
                    left
                } else {
                    right
                };

                if others.contains(&self.known.ties().lead(other)) {
                    self.compare_links(pair, is_opposite);
                }
            }
        }

        for (group, side) in shared {
            self.share_link(terms, (group, side), (left, right));
        }
    }

    /// Passes what links say about the sums on one side of a new pair and of others in its group on to the other side.
    fn share_links(&mut self, terms: &Terms, group: usize, pair: [usize; 2]) {
        for side in [0, 1] {
            for direction in [0, 1] {
                let nearest = self.known.nearest(direction, pair[side], |lead| {
                    self.sum_in_group(terms, group, side, lead, Some(pair[side]))
                });

                for (other, limit) in nearest {
                    let (left, right) = directed((pair[1 - side], partner(terms, group, side, other)), direction == 1);

                    self.link_shifted(left, right, 0, &limit);
                }
            }
        }
    }

    /// Passes what a new link says about the sums on one side of a group on to the other side. Other sums of the group
    /// that lie behind these ones got their limits before.
    fn share_link(&mut self, terms: &Terms, (group, side): (usize, usize), (left, right): (usize, usize)) {
        let [lefts, rights] = [(1, left), (0, right)].map(|(direction, sum)| {
            self.known
                .nearest(direction, sum, |lead| self.sum_in_group(terms, group, side, lead, None))
        });

        let link = self.known.link(left, right);

        for (left, first) in &lefts {
            for (right, last) in &rights {
                let [left, right] = [*left, *right].map(|sum| partner(terms, group, side, sum));

                self.link_shifted(left, right, 0, &first.plus(&link).plus(last));
            }
        }
    }

    /// Returns a sum on one side of a group that is tied to `lead`, other than `excluded`. One is enough, because what
    /// the group says about the others follows from the ties between them.
    fn sum_in_group(
        &self,
        terms: &Terms,
        group: usize,
        side: usize,
        lead: usize,
        excluded: Option<usize>,
    ) -> Option<usize> {
        let ties = self.known.ties();

        let (pairs, sums) = (terms.differences.pairs(group), ties.used(lead));

        // The newest sums are the most likely ones to be in both lists.
        if pairs.len() < sums.len() {
            pairs
                .iter()
                .rev()
                .map(|(left, right)| {
                    if side == 0 {
                        *left
                    } else {
                        *right
                    }
                })
                .find(|sum| Some(*sum) != excluded && *sum != 0 && ties.lead(*sum) == lead)
        } else {
            sums.iter()
                .rev()
                .copied()
                .find(|sum| Some(*sum) != excluded && terms.differences.partner(group, side, *sum).is_some())
        }
    }

    /// Gives the right side of a pair the limits that it has to the opposite of the pair's difference. These say what
    /// the range of each left side means for the right sides of all pairs in the group.
    fn link_opposite(&mut self, opposite: usize, pair: (usize, usize)) {
        let levels = [0, 1].map(|end| self.known.end(end, pair.0).iter().map(|(level, _)| *level).collect::<Vec<_>>());

        for (end, levels) in levels.into_iter().enumerate() {
            for level in levels {
                self.link_opposite_end(opposite, pair, end, level);
            }
        }
    }

    fn link_opposite_end(&mut self, opposite: usize, (sum, other): (usize, usize), end: usize, level: usize) {
        // The ranges of the difference and its opposite say the same.
        if sum == 0 || other == 0 {
            return;
        }

        let Some(limit) = self.known.end(end, sum).at(level).cloned() else {
            return;
        };

        let (left, right) = directed((other, opposite), end == 1);

        self.link_shifted(left, right, level, &limit);
    }

    /// Adds a limit that follows from the same one for another pair, unless the ranges already say it.
    fn link_shifted(&mut self, left: usize, right: usize, level: usize, limit: &Limit) {
        let shifted = self.shifted.as_mut().expect("there are pairs");

        // Most values only have the range of their type, and then a link for each pair would say nothing new.
        if left != right
            && !shifted.is_within_ranges(left, right, level, limit)
            && shifted.add(left, right, level, limit)
        {
            shifted.tie(left, right);
            self.is_linked = true;
            self.touched.insert(left);
        }
    }

    fn compare_pair(&mut self, pair: (usize, usize, usize), is_opposite: bool) {
        self.compare_links(pair, is_opposite);
        self.compare_ends(pair, is_opposite, 0);
    }

    fn compare_links(&mut self, (group, left, right): (usize, usize, usize), is_opposite: bool) {
        #[cfg(test)]
        {
            self.comparisons += 1;
        }

        let (left, right) = directed((left, right), is_opposite);

        // Operations only get ranges, so the links between sums are the same on every level.
        if let Some(limit) = self.known.linked(left, right) {
            self.tighten_group(group, is_opposite, 0, limit);
        }
    }

    /// A pair is limited through zero when both of its sums are.
    fn compare_ends(&mut self, (group, left, right): (usize, usize, usize), is_opposite: bool, level: usize) {
        let (left, right) = directed((left, right), is_opposite);

        let (from, to) = (self.known.end(0, left), self.known.end(1, right));

        let limits = from
            .iter()
            .chain(to.iter())
            .map(|(other, _)| level.max(*other))
            .filter_map(|level| Some((level, from.at(level)?.plus(to.at(level)?))))
            .collect::<Vec<_>>();

        for (level, limit) in limits {
            self.tighten_group(group, is_opposite, level, limit);
        }
    }

    fn tighten_group(&mut self, group: usize, is_opposite: bool, level: usize, limit: Limit) {
        let least = &mut self.least.get_mut(&group).expect("the group has pairs")[usize::from(is_opposite)];

        if !least.is_within(level, &limit) {
            self.changes.push(Change::Least(group, is_opposite, least.clone()));
            least.tighten(level, limit);
            self.unshared.insert((level, group, is_opposite), 0);
        }
    }

    /// Adds the same value to both sides of what is known on a level, or subtracts it from both.
    pub(super) fn shift(
        &mut self,
        terms: &Terms,
        level: usize,
        changed: &BTreeSet<(usize, usize)>,
    ) -> Option<BTreeSet<(usize, usize)>> {
        for (end, lead) in changed {
            for index in 0..self.known.ties().used(*lead).len() {
                let sum = self.known.ties().used(*lead)[index];

                for index in 0..self.pairs[sum].len() {
                    let pair = self.pairs[sum][index];

                    self.compare_ends(pair, (sum == pair.1) != (*end == 0), level);

                    if sum == pair.1
                        && let Some(opposite) = terms.differences.opposite(pair.0)
                    {
                        self.link_opposite_end(opposite, (pair.1, pair.2), *end, level);
                    }
                }
            }
        }

        let shifted = self.shifted.as_mut().expect("there are pairs");

        for (end, sum) in changed {
            let known = self.known.end(*end, *sum);
            let limit = known.at(level).expect("a range that got smaller has an end");

            shifted.tighten(*end, *sum, level, limit);
        }

        while let Some(entry) = self.unshared.first_entry().filter(|entry| entry.key().0 == level) {
            let ((_, group, is_opposite), first) = entry.remove_entry();

            // The limit can't be borrowed while the links change.
            let limit = self.least[&group][usize::from(is_opposite)]
                .at(level)
                .cloned()
                .expect("the group has a limit on this level");

            for pair in &terms.differences.pairs(group)[first..] {
                let (left, right) = directed(*pair, is_opposite);

                self.link_shifted(left, right, level, &limit);
            }
        }

        self.shifted.as_mut().and_then(|shifted| shifted.settle(level))
    }
}

/// A pair of sums, or the pair with the opposite difference.
const fn directed((left, right): (usize, usize), is_opposite: bool) -> (usize, usize) {
    if is_opposite {
        (right, left)
    } else {
        (left, right)
    }
}

/// The other side of the pair that a sum is in.
fn partner(terms: &Terms, group: usize, side: usize, sum: usize) -> usize {
    terms
        .differences
        .partner(group, side, sum)
        .expect("the sum is on this side of the group")
}
