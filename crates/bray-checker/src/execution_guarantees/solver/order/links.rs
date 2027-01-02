use hashbrown::HashMap;

use super::limits::{Limit, LimitByLevel};

/// The limits between two sums that aren't zero. The newest ones can be removed again.
#[derive(Clone, Default)]
pub(super) struct Links {
    links: Vec<Link>,
    by_pair: HashMap<(usize, usize), usize>,
    /// The links that limit each sum, and those that limit others by it.
    by_sum: [Vec<Vec<usize>>; 2],
}

/// Says by how much the first sum exceeds the second one at most.
#[derive(Clone)]
struct Link {
    pair: [usize; 2],
    limits: LimitByLevel,
    /// The place of the link among those of each of its sums.
    places: [usize; 2],
}

/// The link that a new limit changed with its old limits, or `None` when the newest link didn't exist before.
pub(super) type LinkChange = Option<(usize, LimitByLevel)>;

impl Links {
    pub(super) fn add_sum(&mut self) {
        for links in &mut self.by_sum {
            links.push(Vec::new());
        }
    }

    pub(super) const fn sums(&self) -> usize {
        self.by_sum[0].len()
    }

    /// Removes the last sums, which have no links anymore.
    pub(super) fn truncate(&mut self, sums: usize) {
        for links in &mut self.by_sum {
            links.truncate(sums);
        }
    }

    /// Adds a limit from a level on, unless the link already has a smaller one.
    pub(super) fn tighten(&mut self, left: usize, right: usize, level: usize, limit: &Limit) -> Option<LinkChange> {
        let known = self.by_pair.get(&(left, right)).copied();

        if let Some(id) = known {
            let limits = &mut self.links[id].limits;

            if limits.is_within(level, limit) {
                return None;
            }

            let old = limits.clone();

            limits.tighten(level, limit.clone());

            return Some(Some((id, old)));
        }

        let id = self.links.len();
        let mut limits = LimitByLevel::default();

        limits.tighten(level, limit.clone());

        let places = [self.by_sum[0][left].len(), self.by_sum[1][right].len()];

        self.links.push(Link { pair: [left, right], limits, places });
        self.by_pair.insert((left, right), id);
        self.by_sum[0][left].push(id);
        self.by_sum[1][right].push(id);

        Some(None)
    }

    /// Takes back the newest change.
    pub(super) fn undo(&mut self, change: LinkChange) {
        if let Some((id, old)) = change {
            self.links[id].limits = old;

            return;
        }

        let Link { pair: [left, right], .. } = self.links.pop().expect("the newest link is there");

        self.by_pair.remove(&(left, right));
        self.by_sum[0][left].pop();
        self.by_sum[1][right].pop();
    }

    /// Takes the links of a sum away from the other sums, which don't need them anymore. The sum itself keeps them.
    /// Returns the links with the side of the other sum.
    pub(super) fn detach(&mut self, sum: usize) -> Vec<(usize, usize)> {
        let detached =
            [0, 1].map(|side| self.by_sum[side][sum].iter().map(move |id| (*id, 1 - side)).collect::<Vec<_>>());

        let detached = detached
            .into_iter()
            .flatten()
            .filter(|(id, _)| self.links[*id].pair != [sum, sum])
            .collect::<Vec<_>>();

        for (id, side) in &detached {
            let Link { pair, places, .. } = &self.links[*id];

            let (list, place) = (&mut self.by_sum[*side][pair[*side]], places[*side]);

            list.swap_remove(place);

            if let Some(moved) = list.get(place) {
                self.links[*moved].places[*side] = place;
            }
        }

        detached
    }

    /// Gives a link back to the sum that it was taken away from last.
    pub(super) fn attach(&mut self, id: usize, side: usize) {
        let Link { pair, places, .. } = &self.links[id];

        let (list, place) = (&mut self.by_sum[side][pair[side]], places[side]);

        list.push(id);

        let last = list.len() - 1;

        if place < last {
            list.swap(place, last);

            let moved = list[last];

            self.links[moved].places[side] = last;
        }
    }

    pub(super) fn pair(&self, id: usize) -> [usize; 2] {
        self.links[id].pair
    }

    /// How many links a sum has.
    pub(super) fn count(&self, sum: usize) -> usize {
        self.by_sum.iter().map(|links| links[sum].len()).sum()
    }

    pub(super) fn has(&self, side: usize, sum: usize) -> bool {
        !self.by_sum[side][sum].is_empty()
    }

    /// Returns one of the limits that `last` returns.
    pub(super) fn nth(&self, side: usize, sum: usize, index: usize) -> Option<(usize, &Limit)> {
        let Link { pair, limits, .. } = &self.links[*self.by_sum[side][sum].get(index)?];

        Some((pair[1 - side], last(limits)))
    }

    /// Returns the sums that links limit a sum by, or that they limit by it.
    pub(super) fn of(&self, side: usize, sum: usize) -> impl Iterator<Item = (usize, &LimitByLevel)> {
        self.by_sum[side][sum].iter().map(move |id| {
            let Link { pair, limits, .. } = &self.links[*id];

            (pair[1 - side], limits)
        })
    }

    /// Returns the limits that all levels together find for the links of a sum.
    pub(super) fn last(&self, side: usize, sum: usize) -> impl Iterator<Item = (usize, &Limit)> {
        self.of(side, sum).map(|(other, limits)| (other, last(limits)))
    }

    pub(super) fn between(&self, left: usize, right: usize) -> Option<&Limit> {
        self.by_pair.get(&(left, right)).map(|id| last(&self.links[*id].limits))
    }

    /// The limit of a link that holds without the range of any operation.
    pub(super) fn known_between(&self, left: usize, right: usize) -> Option<&Limit> {
        self.by_pair.get(&(left, right)).and_then(|id| self.links[*id].limits.at(0))
    }

    pub(super) fn pairs(&self) -> impl Iterator<Item = (usize, usize)> {
        self.links.iter().map(|Link { pair: [left, right], .. }| (*left, *right))
    }
}

fn last(limits: &LimitByLevel) -> &Limit {
    limits.last().expect("a link has a limit")
}
