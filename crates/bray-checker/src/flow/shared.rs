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

impl<T> Node<T> {
    fn is_shared_with(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Part(part), Self::Part(other)) => Rc::ptr_eq(part, other),
            (Self::Nodes(nodes), Self::Nodes(other)) => Rc::ptr_eq(nodes, other),
            _ => false,
        }
    }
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

    /// Joins each item that differs from the one of another list and returns whether something changed. `join` returns
    /// the new item, or nothing to keep the item of this list.
    ///
    /// A part that ends up with the items of the other list is shared with it. So when a list joins many lists that differ
    /// little from each other, each join only looks at what is new.
    pub(super) fn join_items(&mut self, other: &Self, mut join: impl FnMut(usize, &T, &T) -> Option<T>) -> bool
    where
        T: PartialEq,
    {
        assert_eq!(self.length, other.length, "states of one body have the same length");

        join_node_items(&mut self.nodes, &other.nodes, 0, self.span, &mut join)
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

/// Joins the items below some nodes. The first item has the position `start`.
fn join_node_items<T: Clone + PartialEq>(
    nodes: &mut Rc<[Node<T>]>,
    others: &Rc<[Node<T>]>,
    start: usize,
    span: usize,
    join: &mut impl FnMut(usize, &T, &T) -> Option<T>,
) -> bool {
    let mut changed = false;

    for (index, (other, start)) in others.iter().zip((start..).step_by(span)).enumerate() {
        match (&nodes[index], other) {
            (Node::Part(part), Node::Part(added)) => {
                if Rc::ptr_eq(part, added) {
                    continue;
                }

                let mut joined = Vec::new();
                let mut equals_other = true;

                for (position, (item, added)) in part.iter().zip(added.iter()).enumerate() {
                    if item == added {
                        continue;
                    }

                    match join(start + position, item, added) {
                        Some(new) if new != *item => {
                            equals_other &= new == *added;
                            joined.push((position, new));
                        }
                        _ => equals_other = false,
                    }
                }

                changed |= !joined.is_empty();

                if equals_other {
                    Rc::make_mut(nodes)[index] = other.clone();
                } else if !joined.is_empty()
                    && let Node::Part(part) = &mut Rc::make_mut(nodes)[index]
                {
                    let part = Rc::make_mut(part);

                    for (position, new) in joined {
                        part[position] = new;
                    }
                }
            }
            (Node::Nodes(below), Node::Nodes(added)) => {
                if Rc::ptr_eq(below, added) {
                    continue;
                }

                // The lists above only change when something below them does.
                let mut joined = Rc::clone(below);

                changed |= join_node_items(&mut joined, added, start, span / BRANCHES, join);

                if !Rc::ptr_eq(below, &joined) {
                    Rc::make_mut(nodes)[index] = Node::Nodes(joined);
                }
            }
            _ => unreachable!("lists of the same length have the same tree"),
        }
    }

    if nodes.iter().zip(others.iter()).all(|(node, other)| node.is_shared_with(other)) {
        *nodes = Rc::clone(others);
    }

    changed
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
    fn joining_items_shares_the_parts_that_become_equal() {
        let empty = SharedList::filled(0, 1_000, 4);

        let (mut left, mut right) = (empty.clone(), empty);

        left[0] = 1;
        left[500] = 5;
        right[0] = 2;
        right[999] = 3;

        let larger = |_: usize, item: &i32, other: &i32| (other > item).then_some(*other);

        assert!(left.join_items(&right, larger));

        let items = left.iter().copied().enumerate().filter(|(_, item)| *item != 0);

        assert_eq!(items.collect::<Vec<_>>(), [(0, 2), (500, 5), (999, 3)]);

        // Only the part with an item of its own is left to look at.
        assert_eq!(left.unshared(&right), [500, 501, 502, 503]);
        assert!(!left.join_items(&right, larger));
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
