use std::sync::Arc;

use bray_base::shared_slice;

use crate::{SemanticIds, SemanticValue, StaticSymbolId, StructFieldSymbolId, SymbolIds, SymbolOrdinal};

/// The storage that an entry of a `borrows(...)` or `writes(...)` clause starts from.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, SemanticValue)]
pub enum AccessPathRoot<I: SemanticIds = SymbolIds> {
    /// `self`.
    #[semantic(tag = 1)]
    Receiver,
    /// The parameter at this position of the declaration.
    #[semantic(tag = 2)]
    Parameter(SymbolOrdinal),
    /// `external`, the storage outside the program.
    #[semantic(tag = 3)]
    External,
    /// A static, or the raw pointer that a reference to native storage gives. A static with generic parameters has its
    /// arguments, because each list of arguments names storage of its own.
    #[semantic(tag = 4)]
    Static(I::Symbol<StaticSymbolId>, Option<I::Substitution>),
    /// `static`, which stands for every static. Only a `writes(...)` clause has it.
    #[semantic(tag = 5)]
    EveryStatic,
}

/// A step of an access path in a `borrows(...)` or `writes(...)` entry, after its root.
///
/// A field step selects on the target of a borrow, as in an expression.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, SemanticValue)]
pub enum AccessPathStep<I: SemanticIds = SymbolIds> {
    /// A field of a struct.
    #[semantic(tag = 1)]
    Field(I::Symbol<StructFieldSymbolId>),
    /// An element of a tuple.
    #[semantic(tag = 2)]
    TupleElement(SymbolOrdinal),
    /// `.*`, the target of a borrow, a box or a raw pointer.
    #[semantic(tag = 3)]
    Target,
    /// `[i]`, one element of an array, a slice or a raw pointer.
    #[semantic(tag = 4)]
    Element(AccessPathBound<I>),
    /// `[a..b]`, a range of elements of an array, a slice or a raw pointer. A bound that the source leaves out reaches to
    /// that side of the elements.
    #[semantic(tag = 5)]
    Range(Option<AccessPathBound<I>>, Option<AccessPathBound<I>>),
}

/// An index or a bound of a range in an access path. It has the value from the entry of a call.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, SemanticValue)]
pub enum AccessPathBound<I: SemanticIds = SymbolIds> {
    /// An integer literal.
    #[semantic(tag = 1)]
    Literal(u64),
    /// The value that a path from an input names.
    #[semantic(tag = 2)]
    Path(Arc<AccessPath<I>>),
}

impl<I: SemanticIds> AccessPathStep<I> {
    /// Whether this step selects everything that another one selects. An index or a bound that isn't a literal has the
    /// same value only where the same path names it.
    fn covers(&self, other: &Self) -> bool {
        // A range starts at zero and ends with the elements unless it says something else.
        let starts_before =
            |start: &Option<AccessPathBound<I>>, other: Option<&AccessPathBound<I>>| match (start, other) {
                (None, _) => true,
                (Some(AccessPathBound::Literal(0)), None) => true,
                (Some(_), None) => false,
                (Some(start), Some(other)) => start.is_at_most(other),
            };

        match (self, other) {
            (Self::Range(start, end), Self::Element(index)) => {
                let is_before_end = match (index, end) {
                    (_, None) => true,
                    (AccessPathBound::Literal(index), Some(AccessPathBound::Literal(end))) => index < end,
                    _ => false,
                };

                starts_before(start, Some(index)) && is_before_end
            }
            (Self::Range(start, end), Self::Range(other_start, other_end)) => {
                let ends_after = match (end, other_end) {
                    (None, _) => true,
                    (Some(_), None) => false,
                    (Some(end), Some(other)) => other.is_at_most(end),
                };

                starts_before(start, other_start.as_ref()) && ends_after
            }
            (step, other) => step == other,
        }
    }

    /// Whether this step may select something that another one selects, for some values of the indexes and the bounds.
    fn may_cover(&self, other: &Self) -> bool {
        self == other || self.selects_elements() && other.selects_elements()
    }

    /// Whether this step selects elements of a sequence.
    pub const fn selects_elements(&self) -> bool {
        matches!(self, Self::Element(_) | Self::Range(..))
    }

    /// Whether what `other` names from the same storage lies within what `steps` name, whatever values the indexes and the
    /// bounds have.
    pub fn leads_to(steps: &[Self], other: &[Self]) -> bool {
        steps.len() <= other.len() && steps.iter().zip(other).all(|(step, other)| step.covers(other))
    }

    /// Whether what `other` names from the same storage may lie within what `steps` name.
    pub fn may_lead_to(steps: &[Self], other: &[Self]) -> bool {
        steps.len() <= other.len() && steps.iter().zip(other).all(|(step, other)| step.may_cover(other))
    }
}

impl<I: SemanticIds> AccessPathBound<I> {
    /// Whether the value is known not to be larger than another one.
    fn is_at_most(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Literal(value), Self::Literal(other)) => value <= other,
            (bound, other) => bound == other,
        }
    }
}

/// An entry of a `borrows(...)` or `writes(...)` clause: a root and the steps after it.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, SemanticValue)]
pub struct AccessPath<I: SemanticIds = SymbolIds> {
    root: AccessPathRoot<I>,
    steps: Arc<[AccessPathStep<I>]>,
    /// The kind of an entry of a `borrows(...)` clause written as a borrow of the path, such as `&item.name`.
    borrow: Option<crate::BorrowKind>,
}

impl<I: SemanticIds> AccessPath<I> {
    /// Creates a path from its root and the steps after it.
    pub fn new(root: AccessPathRoot<I>, steps: impl IntoIterator<Item = AccessPathStep<I>>) -> Self {
        Self { root, steps: shared_slice(steps), borrow: None }
    }

    /// Returns the entry that borrows this path with a borrow of the given kind.
    #[must_use]
    pub fn borrowed(mut self, kind: crate::BorrowKind) -> Self {
        self.borrow = Some(kind);

        self
    }

    /// Returns the kind of the borrow that the entry writes, or none for an entry that names the value of the path.
    pub const fn borrow(&self) -> Option<crate::BorrowKind> {
        self.borrow
    }

    /// Returns the storage that the path starts from.
    pub const fn root(&self) -> &AccessPathRoot<I> {
        &self.root
    }

    /// Whether the path starts from storage that no input of a call leads to.
    pub const fn is_outside(&self) -> bool {
        matches!(
            self.root,
            AccessPathRoot::External | AccessPathRoot::Static(..) | AccessPathRoot::EveryStatic
        )
    }

    /// Returns the steps of the path after its root, in order.
    pub fn steps(&self) -> &[AccessPathStep<I>] {
        &self.steps
    }

    /// Whether a step selects only some elements of a sequence.
    pub fn selects_elements(&self) -> bool {
        self.steps.iter().any(AccessPathStep::selects_elements)
    }

    /// Returns the paths of the indexes and the bounds of the steps, without those inside them.
    pub fn bounds(&self) -> impl Iterator<Item = &Self> {
        self.steps
            .iter()
            .flat_map(|step| match step {
                AccessPathStep::Element(index) => [Some(index), None],
                AccessPathStep::Range(start, end) => [start.as_ref(), end.as_ref()],
                AccessPathStep::Field(_) | AccessPathStep::TupleElement(_) | AccessPathStep::Target => [None, None],
            })
            .flatten()
            .filter_map(|bound| match bound {
                AccessPathBound::Path(path) => Some(&**path),
                AccessPathBound::Literal(_) => None,
            })
    }

    /// Whether what another entry of the same callable names lies within what this one names, whatever values the inputs
    /// have.
    pub fn covers(&self, other: &Self) -> bool {
        self.covers_root(other) && AccessPathStep::leads_to(&self.steps, &other.steps)
    }

    /// Whether what another entry of the same callable names may lie within what this one names, for some values of the
    /// inputs.
    pub fn may_cover(&self, other: &Self) -> bool {
        self.covers_root(other) && AccessPathStep::may_lead_to(&self.steps, &other.steps)
    }

    /// Returns the entries of two lists that an entry of the other list covers, where a missing list names everything.
    pub fn within_both(limit: Option<&[Self]>, entries: &[Self], covers: fn(&Self, &Self) -> bool) -> Vec<Self> {
        let is_within = |entry: &&Self, limit: &[Self]| limit.iter().any(|allowed| covers(allowed, entry));
        let limit_within = limit.unwrap_or_default().iter().filter(|entry| is_within(entry, entries));
        let entries_within = entries.iter().filter(|entry| limit.is_none_or(|limit| is_within(entry, limit)));
        let mut kept = Vec::new();

        for entry in limit_within.chain(entries_within) {
            if !kept.contains(entry) {
                kept.push(entry.clone());
            }
        }

        kept
    }

    fn covers_root(&self, other: &Self) -> bool {
        let is_same = self.root == other.root
            || self.root == AccessPathRoot::EveryStatic && matches!(other.root, AccessPathRoot::Static(..));

        is_same && Self::covers_kind(self.borrow, other.borrow)
    }

    /// Whether an entry of the kind `kind` covers one of the kind `other` within its path. A borrow covers the borrows
    /// held in the storage that it reaches, and a mutable borrow covers a shared one. A value covers only values.
    pub const fn covers_kind(kind: Option<crate::BorrowKind>, other: Option<crate::BorrowKind>) -> bool {
        matches!(
            (kind, other),
            (Some(crate::BorrowKind::Mutable), _)
                | (Some(crate::BorrowKind::Shared), None | Some(crate::BorrowKind::Shared))
                | (None, None)
        )
    }
}

/// An `isolated(storage = ..., from = ...)` condition of a declaration: nothing that `from` reaches holds an indirection
/// whose target lies in the storage that `storage` names. Both paths have a step for each target that they go through,
/// also where the source doesn't write `.*`.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, SemanticValue)]
pub struct Isolation<I: SemanticIds = SymbolIds> {
    storage: AccessPath<I>,
    from: AccessPath<I>,
}

impl<I: SemanticIds> Isolation<I> {
    /// Creates the condition from the storage that nothing points into and the path that it is isolated from.
    pub const fn new(storage: AccessPath<I>, from: AccessPath<I>) -> Self {
        Self { storage, from }
    }

    /// Returns the storage that nothing points into.
    pub const fn storage(&self) -> &AccessPath<I> {
        &self.storage
    }

    /// Returns the path, or `external`, that the storage is isolated from.
    pub const fn from(&self) -> &AccessPath<I> {
        &self.from
    }
}

/// What the `borrows(...)` and `writes(...)` clauses of a declaration, a lambda or a callable type name, and the
/// `isolated(...)` conditions of its `requires(...)` and `ensures(...)` clauses, for every call or in a `when(...)` group.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, SemanticValue)]
pub struct AccessClauses<I: SemanticIds = SymbolIds> {
    borrows: Option<Arc<[AccessPath<I>]>>,
    writes: Option<Arc<[AccessPath<I>]>>,
    required: Arc<[Isolation<I>]>,
    isolated: Arc<[Isolation<I>]>,
    /// Whether the declaration is a foreign one. Its result can then lead outside the program unless a `borrows(...)`
    /// clause says something else.
    foreign: bool,
}

impl<I: SemanticIds> Default for AccessClauses<I> {
    fn default() -> Self {
        Self::new(None, None, [], [])
    }
}

impl<I: SemanticIds> AccessClauses<I> {
    /// Creates the clauses from the entries of each kind, or none for a clause that isn't there.
    pub fn new(
        borrows: Option<Arc<[AccessPath<I>]>>,
        writes: Option<Arc<[AccessPath<I>]>>,
        required: impl IntoIterator<Item = Isolation<I>>,
        isolated: impl IntoIterator<Item = Isolation<I>>,
    ) -> Self {
        Self {
            borrows,
            writes,
            required: shared_slice(required),
            isolated: shared_slice(isolated),
            foreign: false,
        }
    }

    /// Records whether these are the clauses of a foreign declaration.
    #[must_use]
    pub fn with_foreign(self, foreign: bool) -> Self {
        Self { foreign, ..self }
    }

    /// Returns the clauses of the same declaration with other entries.
    #[must_use]
    pub fn with_entries(
        &self,
        borrows: Option<Arc<[AccessPath<I>]>>,
        writes: Option<Arc<[AccessPath<I>]>>,
        required: impl IntoIterator<Item = Isolation<I>>,
        isolated: impl IntoIterator<Item = Isolation<I>>,
    ) -> Self {
        Self::new(borrows, writes, required, isolated).with_foreign(self.foreign)
    }

    /// Returns what the `borrows(...)` clause names, when there is one.
    pub fn borrows(&self) -> Option<&[AccessPath<I>]> {
        self.borrows.as_deref()
    }

    /// Returns the entries for storage that no input leads to, through which the result can lead there: a static or
    /// `external`. The result of a foreign declaration without a `borrows(...)` clause can lead outside the program.
    pub fn outside_borrows(&self) -> impl Iterator<Item = AccessPath<I>> {
        let external = (self.foreign && self.borrows.is_none()).then(|| AccessPath::new(AccessPathRoot::External, []));

        self.borrows()
            .unwrap_or_default()
            .iter()
            .filter(|entry| entry.is_outside())
            .cloned()
            .chain(external)
    }

    /// Returns what the `writes(...)` clause names, when there is one.
    pub fn writes(&self) -> Option<&[AccessPath<I>]> {
        self.writes.as_deref()
    }

    /// Returns the `isolated(...)` conditions that a call requires.
    pub fn required(&self) -> &[Isolation<I>] {
        &self.required
    }

    /// Returns the `isolated(...)` postconditions.
    pub fn isolated(&self) -> &[Isolation<I>] {
        &self.isolated
    }

    /// Returns the clauses that a call follows when it follows these and `other`. They require what these require and
    /// promise what either promises. The promises of `other` that these don't have come first.
    ///
    /// Entries for elements that may be the same ones stay, because the call can use such an element.
    pub fn narrowed_by(&self, other: &Self) -> Self {
        self.combined_with(other, AccessPath::may_cover)
    }

    /// Returns the clauses for a body that has to stay within these and within `other`, like `narrowed_by`. An entry stays
    /// only when the other clauses allow all that it names.
    pub fn limited_by(&self, other: &Self) -> Self {
        self.combined_with(other, AccessPath::covers)
    }

    fn combined_with(&self, other: &Self, covers: fn(&AccessPath<I>, &AccessPath<I>) -> bool) -> Self {
        let both = |left: Option<&[AccessPath<I>]>, right: Option<&[AccessPath<I>]>| {
            right.map_or_else(
                || left.map(Arc::from),
                |right| Some(AccessPath::within_both(left, right, covers).into()),
            )
        };

        Self {
            borrows: both(self.borrows(), other.borrows()),
            writes: both(self.writes(), other.writes()),
            required: Arc::clone(&self.required),
            isolated: other
                .isolated
                .iter()
                .filter(|isolation| !self.isolated.contains(isolation))
                .chain(self.isolated.iter())
                .cloned()
                .collect(),
            foreign: self.foreign,
        }
    }

    /// Whether an entry names a static with generic parameters. What it names then depends on the arguments of a call.
    pub fn names_generic_static(&self) -> bool {
        [self.borrows(), self.writes()]
            .into_iter()
            .flatten()
            .flatten()
            .any(|path| matches!(path.root(), AccessPathRoot::Static(_, Some(_))))
    }

    /// Returns the clauses with other arguments for the statics that `borrows(...)` and `writes(...)` name.
    pub fn try_map_static_arguments<E>(
        &self,
        mut map: impl FnMut(&I::Substitution) -> Result<I::Substitution, E>,
    ) -> Result<Self, E> {
        let mut mapped = |paths: &Option<Arc<[AccessPath<I>]>>| {
            let Some(paths) = paths else {
                return Ok(None);
            };

            let paths = paths
                .iter()
                .map(|path| {
                    let mut path = path.clone();

                    if let AccessPathRoot::Static(_, Some(arguments)) = &mut path.root {
                        *arguments = map(arguments)?;
                    }

                    Ok(path)
                })
                .collect::<Result<_, E>>()?;

            Ok(Some(paths))
        };

        Ok(Self {
            borrows: mapped(&self.borrows)?,
            writes: mapped(&self.writes)?,
            required: Arc::clone(&self.required),
            isolated: Arc::clone(&self.isolated),
            foreign: self.foreign,
        })
    }

    /// Returns the clauses of a call that follows both these and `other`, with the `isolated(...)` postconditions of both.
    /// The call requires only the conditions of these.
    #[must_use]
    pub fn joined_with(&self, other: &Self) -> Self {
        let added = other.isolated.iter().filter(|isolation| !self.isolated.contains(isolation));

        Self {
            isolated: self.isolated.iter().chain(added).cloned().collect(),
            ..self.narrowed_by(other)
        }
    }

    /// Returns whether there is no clause and no such condition.
    pub fn is_empty(&self) -> bool {
        self.borrows.is_none() && self.writes.is_none() && self.required.is_empty() && self.isolated.is_empty()
    }
}
