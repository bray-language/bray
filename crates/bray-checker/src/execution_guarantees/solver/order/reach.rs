use std::collections::VecDeque;

use hashbrown::HashMap;
use num_bigint::BigInt;

use super::chains::Chains;
use super::limits::Limit;
use super::links::Links;

/// Follows the chains that lead away from a sum, one link at a time.
#[derive(Clone)]
pub(super) struct Walk {
    start: usize,
    /// Which of its links lead away from a sum. They limit it on the right side, and others by it on the left side.
    direction: usize,
    /// The smallest limit that the chains so far give the start and each sum. The start itself has one when a chain leads
    /// back to it.
    limits: HashMap<usize, Limit>,
    /// The sums with links that have to be followed.
    pending: VecDeque<usize>,
    /// How many links of the first pending sum were followed.
    followed: usize,
}

impl Walk {
    pub(super) fn new(start: usize, direction: usize) -> Self {
        Self {
            start,
            direction,
            limits: HashMap::new(),
            pending: VecDeque::from([start]),
            followed: 0,
        }
    }

    pub(super) const fn limits(&self) -> &HashMap<usize, Limit> {
        &self.limits
    }

    /// Follows one more link, unless all limits that lead to `target` are known. A chain ends where `is_followed` says so
    /// about the sum that it gets to and its limit.
    pub(super) fn follow_next(
        &mut self,
        links: &Links,
        target: usize,
        is_followed: impl FnOnce(usize, &Limit) -> bool,
    ) -> bool {
        while let Some(sum) = self.pending.front().copied() {
            // A chain that goes on from the target never comes back to it with a smaller limit.
            if sum == target && sum != self.start && self.followed == 0 {
                if self.pending.iter().all(|sum| *sum == target) {
                    return false;
                }

                self.pending.rotate_left(1);

                continue;
            }

            let Some((other, link)) = links.nth(self.direction, sum, self.followed) else {
                self.pending.pop_front();
                self.followed = 0;

                continue;
            };

            self.followed += 1;

            let limit = if sum == self.start {
                link.clone()
            } else {
                self.limits[&sum].plus(link)
            };

            if self.limits.get(&other).is_none_or(|known| limit < *known) && is_followed(other, &limit) {
                self.limits.insert(other, limit);

                if other != self.start {
                    self.pending.push_back(other);
                }
            }

            return true;
        }

        false
    }
}

/// The sums that chains lead to from one end of a link without getting to its other end. A shortest chain through the link
/// never gets back to where it was, so all sums that it goes through on this side are among them.
///
/// A chain that says no more than the ranges of its two ends isn't followed any further. The ranges already follow every
/// link, so a longer chain through it says no more than the ranges of its own ends.
pub(super) struct Side {
    /// The end of the link on this side, and the other one.
    ends: [usize; 2],
    direction: usize,
    /// The limit that the chains give the end on this side and each sum.
    limits: HashMap<usize, Limit>,
}

impl Side {
    /// Returns the side of a link that has fewer links. Both sides are followed in turns, so the time doesn't depend on
    /// how large the other one is.
    pub(super) fn smaller(chains: &Chains, [left, right]: [usize; 2]) -> Self {
        let mut walk = Walk::new(right, 0);
        let mut other = Walk::new(left, 1);

        loop {
            let Walk { start, direction, .. } = walk;

            let says_more = |sum, limit: &Limit| {
                let [left, right] = directed(direction, start, sum);

                !chains.is_within_ranges(left, right, usize::MAX, limit)
            };

            if !walk.follow_next(chains.links(), other.start, says_more) {
                break;
            }

            std::mem::swap(&mut walk, &mut other);
        }

        let ends = [walk.start, other.start];
        let Walk { direction, mut limits, .. } = walk;

        limits.remove(&ends[1]);
        limits.insert(ends[0], Limit::new(BigInt::ZERO));

        Self { ends, direction, limits }
    }

    pub(super) fn sums(&self) -> impl Iterator<Item = usize> {
        self.limits.keys().copied()
    }

    /// Returns the sums on this side that chains through the link show to differ by a constant from its ends. Each comes
    /// with by how much the left one of this sum and the end on this side exceeds the right one. The end itself is one of
    /// them, unless there are none.
    pub(super) fn equal(&self, chains: &Chains, limit: &Limit) -> Vec<([usize; 2], BigInt)> {
        let [end, other] = self.ends;

        // The limits that chains on this side give each sum and the other end.
        let mut back = self
            .sums()
            .filter_map(|sum| {
                let [left, right] = directed(self.direction, sum, other);

                Some((sum, chains.links().between(left, right)?.clone()))
            })
            .collect::<HashMap<_, _>>();

        let mut pending = back.keys().copied().collect::<VecDeque<_>>();

        while let Some(sum) = pending.pop_front() {
            let limit = back[&sum].clone();

            for (before, link) in chains.links().last(1 - self.direction, sum) {
                let candidate = limit.plus(link);

                if self.limits.contains_key(&before) && back.get(&before).is_none_or(|known| candidate < *known) {
                    back.insert(before, candidate);
                    pending.push_back(before);
                }
            }
        }

        let mut equal = self
            .limits
            .iter()
            .filter(|(sum, there)| {
                back.get(*sum)
                    .is_some_and(|back| back.plus(there).plus(limit) == Limit::new(BigInt::ZERO))
            })
            .map(|(sum, limit)| (directed(self.direction, end, *sum), limit.offset.clone()))
            .collect::<Vec<_>>();

        equal.sort_unstable();

        equal
    }
}

/// The two sides of a limit for a chain that leads away from a sum.
const fn directed(direction: usize, from: usize, to: usize) -> [usize; 2] {
    if direction == 0 {
        [from, to]
    } else {
        [to, from]
    }
}
