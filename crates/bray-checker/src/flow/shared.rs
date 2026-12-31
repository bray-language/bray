use std::ops::{Index, IndexMut, Range};
use std::rc::Rc;

/// How many nodes lie below each node of a list.
const BRANCHES: usize = 32;

/// A list of a fixed length whose copies share every part in which they are the same.
///
/// What an analysis knows at one point of a body mostly equals what it knows at the point before. So a copy for each
/// block costs little, however long the body is, and comparing two of them skips what they share. The parts are the
/// leaves of a tree, because a list of all parts would grow with the body, and each change copies the lists that lead to
/// its part.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct SharedList<T> {
    nodes: Rc<[Node<T>]>,
    length: usize,
    /// How many items each part has, except for the last one, which may have fewer.
    part_length: usize,
    /// How many items lie below each of the nodes, except for the last one.
    span: usize,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum Node<T> {
    Part(Rc<[T]>),
    Nodes(Rc<[Self]>),
}

impl<T: Clone> SharedList<T> {
    /// Creates a list that has the same item everywhere.
    pub(super) fn filled(item: T, length: usize, part_length: usize) -> Self {
        let full = Rc::<[T]>::from(vec![item.clone(); part_length.min(length)]);
        let rest = length % part_length;

        let mut nodes = vec![Node::Part(full); length / part_length];

        // An empty list still has a part, so that no items can be taken from it.
        if rest > 0 || nodes.is_empty() {
            nodes.push(Node::Part(vec![item; rest].into()));
        }

        let mut span = part_length;

        while nodes.len() > BRANCHES {
            nodes = nodes.chunks(BRANCHES).map(|nodes| Node::Nodes(nodes.into())).collect();
            span *= BRANCHES;
        }

        Self { nodes: nodes.into(), length, part_length, span }
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = &T> {
        self.part_starts().flat_map(|start| self.part(start).0)
    }

    /// Returns the positions of all items except for those in shared parts, which are the same in both lists.
    pub(super) fn unshared(&self, other: &Self) -> Vec<usize> {
        let mut found = Vec::new();

        find_unshared(&self.nodes, &other.nodes, 0, self.span, &mut found);

        found
    }

    /// Returns items that lie in one part.
    pub(super) fn slice(&self, range: Range<usize>) -> &[T] {
        let (part, start) = self.part(range.start);

        &part[start..][..range.len()]
    }

    /// Returns items that lie in one part, to change them.
    pub(super) fn slice_mut(&mut self, range: Range<usize>) -> &mut [T] {
        let (part, start) = self.part_mut(range.start);

        &mut part[start..][..range.len()]
    }

    /// Changes the parts that `needs_change` selects.
    pub(super) fn change_parts(&mut self, needs_change: impl Fn(&[T]) -> bool, change: impl Fn(&mut [T])) {
        for start in self.part_starts() {
            if needs_change(self.part(start).0) {
                change(self.part_mut(start).0);
            }
        }
    }

    /// Joins each part with the same part of another list and returns whether something changed. `includes` tells
    /// whether joining the first part with the second one leaves it as it is.
    pub(super) fn join_with(
        &mut self,
        other: &Self,
        includes: impl Fn(&[T], &[T]) -> bool,
        join: impl Fn(&mut [T], &[T]),
    ) -> bool {
        assert_eq!(self.length, other.length, "states of one body have the same length");

        join_nodes(&mut self.nodes, &other.nodes, &includes, &join)
    }

    fn part_starts(&self) -> impl Iterator<Item = usize> + use<T> {
        (0..self.length).step_by(self.part_length)
    }

    /// Returns the part with an item and the position of the item in it.
    fn part(&self, mut index: usize) -> (&[T], usize) {
        let (mut nodes, mut span) = (&self.nodes, self.span);

        loop {
            match &nodes[index / span] {
                Node::Part(part) => return (part, index % span),
                Node::Nodes(below) => nodes = below,
            }

            index %= span;
            span /= BRANCHES;
        }
    }

    /// Returns the part with an item, to change it, and the position of the item in it.
    fn part_mut(&mut self, mut index: usize) -> (&mut [T], usize) {
        let (mut nodes, mut span) = (&mut self.nodes, self.span);

        loop {
            match &mut Rc::make_mut(nodes)[index / span] {
                Node::Part(part) => return (Rc::make_mut(part), index % span),
                Node::Nodes(below) => nodes = below,
            }

            index %= span;
            span /= BRANCHES;
        }
    }
}

/// Adds the positions of the items in parts that aren't shared. The first item has the position `start`.
fn find_unshared<T>(nodes: &[Node<T>], others: &[Node<T>], start: usize, span: usize, found: &mut Vec<usize>) {
    for ((node, other), start) in nodes.iter().zip(others).zip((start..).step_by(span)) {
        match (node, other) {
            (Node::Part(part), Node::Part(other)) if !Rc::ptr_eq(part, other) => {
                found.extend((start..).take(part.len()));
            }
            (Node::Nodes(below), Node::Nodes(other)) if !Rc::ptr_eq(below, other) => {
                find_unshared(below, other, start, span / BRANCHES, found);
            }
            _ => {}
        }
    }
}

fn join_nodes<T: Clone>(
    nodes: &mut Rc<[Node<T>]>,
    incoming: &[Node<T>],
    includes: &impl Fn(&[T], &[T]) -> bool,
    join: &impl Fn(&mut [T], &[T]),
) -> bool {
    let mut changed = false;

    for (index, incoming) in incoming.iter().enumerate() {
        match (&nodes[index], incoming) {
            (Node::Part(part), Node::Part(added)) => {
                if Rc::ptr_eq(part, added) || includes(part, added) {
                    continue;
                }

                let is_included = includes(added, part);

                match &mut Rc::make_mut(nodes)[index] {
                    Node::Part(part) if !is_included => join(Rc::make_mut(part), added),
                    node => *node = incoming.clone(),
                }
            }
            (Node::Nodes(below), Node::Nodes(added)) => {
                // The lists above only change when something below them does.
                let mut below = Rc::clone(below);

                if Rc::ptr_eq(&below, added) || !join_nodes(&mut below, added, includes, join) {
                    continue;
                }

                Rc::make_mut(nodes)[index] = Node::Nodes(below);
            }
            _ => unreachable!("lists of the same length have the same tree"),
        }

        changed = true;
    }

    changed
}

impl<T: Clone> Index<usize> for SharedList<T> {
    type Output = T;

    fn index(&self, index: usize) -> &T {
        let (part, position) = self.part(index);

        &part[position]
    }
}

impl<T: Clone> IndexMut<usize> for SharedList<T> {
    fn index_mut(&mut self, index: usize) -> &mut T {
        let (part, position) = self.part_mut(index);

        &mut part[position]
    }
}

#[cfg(test)]
mod tests {
    use super::SharedList;

    #[test]
    fn a_change_only_unshares_its_own_part() {
        let first = SharedList::filled(0, 10, 4);
        let mut second = first.clone();

        second[9] = 1;

        assert_eq!(first.iter().sum::<i32>(), 0);

        assert_eq!(second.iter().copied().collect::<Vec<_>>(), [0, 0, 0, 0, 0, 0, 0, 0, 0, 1]);

        assert_eq!(first.unshared(&second), [8, 9]);
    }

    #[test]
    fn a_long_list_changes_and_joins_like_a_short_one() {
        const LENGTH: usize = 5_000;

        let includes = |part: &[u8], other: &[u8]| part.iter().zip(other).all(|(item, other)| item | other == *item);

        let join = |part: &mut [u8], other: &[u8]| {
            for (item, other) in part.iter_mut().zip(other) {
                *item |= other;
            }
        };

        let empty = SharedList::filled(0, LENGTH, 4);

        let changed = |positions: &[usize], bit| {
            let mut list = empty.clone();

            for position in positions {
                list[*position] = bit;
            }

            list
        };

        let mut left = changed(&[0, 127, 128, 4_999], 1);
        let right = changed(&[127, 3_000], 2);

        assert_eq!(empty.unshared(&right), [124, 125, 126, 127, 3_000, 3_001, 3_002, 3_003]);

        assert!(left.join_with(&right, includes, join));
        assert!(!left.join_with(&right, includes, join));

        let items = left.iter().copied().enumerate().filter(|(_, item)| *item != 0);

        assert_eq!(items.collect::<Vec<_>>(), [(0, 1), (127, 3), (128, 1), (3_000, 2), (4_999, 1)]);
        assert_eq!(left.iter().count(), LENGTH);
        assert_eq!(left.slice(3_000..3_002), [2, 0]);
        assert_eq!(empty.iter().max(), Some(&0));
    }

    #[test]
    fn a_join_shares_what_the_other_list_already_includes() {
        let includes = |part: &[u8], other: &[u8]| part.iter().zip(other).all(|(item, other)| item | other == *item);

        let join = |part: &mut [u8], other: &[u8]| {
            for (item, other) in part.iter_mut().zip(other) {
                *item |= other;
            }
        };

        let empty = SharedList::filled(0, 8, 4);

        let (mut left, mut right) = (empty.clone(), empty);

        left[0] = 1;
        right[1] = 2;
        right[4] = 4;

        assert!(left.join_with(&right, includes, join));

        assert_eq!(left.iter().copied().collect::<Vec<_>>(), [1, 2, 0, 0, 4, 0, 0, 0]);

        assert_eq!(left.unshared(&right), [0, 1, 2, 3]);

        assert!(!left.join_with(&right, includes, join));
    }
}
