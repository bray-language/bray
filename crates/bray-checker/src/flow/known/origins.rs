use bray_ir::MirValueId;
use bray_symbols::ConstantValueKind;

use crate::constant::integer_to_usize;
use crate::flow::paths::MovePathId;
use crate::{ExecutionCondition, ExecutionConditionKind};

/// Where a body got a pointer to raw memory, which says what can reach the memory besides the pointer.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) enum Origin {
    /// The body allocated the memory.
    Allocation(MirValueId),
    /// A call gave the memory to the body with this result. Code outside the body may know it too, unless the call
    /// promises that the body owns it.
    Given(MirValueId),
    /// The memory is a storage of the body itself.
    Storage(MovePathId),
    /// What a storage held when the body started, or got from other code, leads to the memory.
    Reached(MovePathId),
    /// Code outside the body may know the memory.
    Outside,
    /// The memory may be any other memory, because the check doesn't follow which pointer this is.
    Anywhere,
}

impl Origin {
    /// Whether only the body can reach the memory, when nothing in `shared` is handed to other code.
    fn is_private(self, shared: &Origins) -> bool {
        matches!(self, Self::Allocation(_) | Self::Storage(_)) && !shared.contains(&self)
    }

    /// Whether two pointers may lead to the same memory, after the body has handed `shared` to other code.
    pub(super) fn may_overlap(self, other: Self, shared: &Origins) -> bool {
        self == other
            || [self, other].contains(&Self::Anywhere)
            || !self.is_private(shared) && !other.is_private(shared)
    }
}

/// Whether a pointer to some memory was made from a pointer that other code got. Other code changes only what it
/// reaches through the pointers that it got, even where another pointer leads to the same memory.
pub(super) fn is_handed_over(memory: &Origins, handed: Origin) -> bool {
    memory.contains(&handed) || memory.contains(&Origin::Anywhere) || !memory.is_empty() && handed == Origin::Anywhere
}

/// Whether two pointers may lead to the same memory, after the body has handed `shared` to other code.
pub(super) fn may_overlap(left: &Origins, right: &Origins, shared: &Origins) -> bool {
    left.iter()
        .any(|left| right.iter().any(|right| left.may_overlap(*right, shared)))
}

/// Whether code outside the body may know memory, after the body has handed `shared` to other code.
pub(super) fn is_known_outside(origins: &Origins, shared: &Origins) -> bool {
    origins
        .iter()
        .any(|origin| matches!(origin, Origin::Outside | Origin::Anywhere) || shared.contains(origin))
}

/// Different origins in their order. The search mostly merges large sets and asks whether one contains another, which goes
/// over a list much faster than over a tree.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(super) struct Origins(Vec<Origin>);

impl Origins {
    pub(super) const fn new() -> Self {
        Self(Vec::new())
    }

    pub(super) const fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(super) fn iter(&self) -> std::slice::Iter<'_, Origin> {
        self.0.iter()
    }

    pub(super) fn contains(&self, origin: &Origin) -> bool {
        self.0.binary_search(origin).is_ok()
    }

    pub(super) fn is_subset(&self, others: &Self) -> bool {
        let mut others = others.iter();

        self.0.len() <= others.len() && self.iter().all(|origin| others.any(|other| other == origin))
    }

    pub(super) fn is_disjoint(&self, others: &Self) -> bool {
        !self.iter().any(|origin| others.contains(origin))
    }

    pub(super) fn insert(&mut self, origin: Origin) {
        if let Err(position) = self.0.binary_search(&origin) {
            self.0.insert(position, origin);
        }
    }

    pub(super) fn retain(&mut self, is_kept: impl FnMut(&Origin) -> bool) {
        self.0.retain(is_kept);
    }

    /// Adds the origins of another set, and returns whether some are new.
    pub(super) fn extend(&mut self, others: &Self) -> bool {
        if others.is_subset(self) {
            return false;
        }

        self.0.extend_from_slice(&others.0);
        self.put_in_order();

        true
    }

    fn put_in_order(&mut self) {
        // Two lists that are in order already only take a merge.
        self.0.sort();
        self.0.dedup();
    }
}

impl FromIterator<Origin> for Origins {
    fn from_iter<T: IntoIterator<Item = Origin>>(origins: T) -> Self {
        let mut result = Self(origins.into_iter().collect());

        result.put_in_order();

        result
    }
}

impl From<Origin> for Origins {
    fn from(origin: Origin) -> Self {
        Self(vec![origin])
    }
}

impl IntoIterator for Origins {
    type Item = Origin;
    type IntoIter = std::vec::IntoIter<Origin>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.into_iter()
    }
}

impl<'a> IntoIterator for &'a Origins {
    type Item = &'a Origin;
    type IntoIter = std::slice::Iter<'a, Origin>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

/// The values from a pointer on that a claim speaks of or that an access reaches.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct Extent {
    pub(super) pointer: ExecutionCondition,
    /// How many values, or `None` for one.
    pub(super) count: Option<ExecutionCondition>,
}

impl Extent {
    /// Whether these values include every one of `other`.
    pub(super) fn covers(&self, other: &Self) -> bool {
        let known = |extent: &Self| match &extent.count {
            None => Some(1),
            Some(count) => match count.kind() {
                ExecutionConditionKind::Literal(value) => match value.kind() {
                    ConstantValueKind::Integer(value) => integer_to_usize(value),
                    _ => None,
                },
                _ => None,
            },
        };

        self.pointer == other.pointer
            && (self.count == other.count || known(self).zip(known(other)).is_some_and(|(this, other)| this >= other))
    }
}
