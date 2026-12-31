use std::fmt;
use std::collections::HashSet;
use std::hash::{Hash, Hasher};

use bray_base::{ContentHashBuilder, ContentHasher};

/// Names one piece of a declaration table or of a symbol graph that a semantic result can depend on.
///
/// A result that has read no changed piece still holds after an update. A piece that does not exist is a piece too,
/// because a result can depend on its absence.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct TablePiece(u64);

/// What a [`TablePiece`] names.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum TablePieceKind {
    /// The record of a declaration, by its ID.
    Declaration,
    /// Every declaration of a table.
    Declarations,
    /// The declarations of a source, by its ID.
    SourceDeclarations,
    /// The record of a container without its members, by its ID.
    Container,
    /// The declarations in a container, by its ID.
    ContainerMembers,
    /// Every container of a table.
    Containers,
    /// The container with a module path, by a hash of the path.
    ModuleContainer,
    /// The record of a module part without its members, by its ID.
    ModulePart,
    /// The declarations in a module part, by its ID.
    ModulePartMembers,
    /// The `using` and `export` declarations in a module part, by its ID.
    ModulePartLinks,
    /// Every module part of a table.
    ModuleParts,
    /// The record of a symbol, by its ID. The record of a module does not contain its members.
    Symbol,
    /// The symbols in another one, by its ID.
    SymbolMembers,
    /// The members with one name in a symbol, by a hash of both.
    MemberName,
    /// The module with a path, by a hash of its owner and the path.
    ModulePath,
    /// Every symbol of a kind.
    SymbolsOfKind,
    /// The diagnostics about the declarations of a table.
    Diagnostics,
}

impl TablePiece {
    const KIND_BITS: u32 = 5;

    /// Names a piece by a value that identifies it among the pieces of its kind.
    pub const fn new(kind: TablePieceKind, value: u32) -> Self {
        Self((value as u64) << Self::KIND_BITS | kind as u64)
    }

    /// Names a piece by the hash of a key. Two keys with one hash count as the same piece, so both change together.
    pub fn of_key(kind: TablePieceKind, key: impl Hash) -> Self {
        let mut hasher = ContentHasher::default();

        key.hash(&mut hasher);

        Self(hasher.finish() << Self::KIND_BITS | kind as u64)
    }
}

/// Learns which pieces of a table are read. A table without a reader costs one comparison for each access.
#[derive(Clone, Copy, Debug, Default)]
pub struct PieceReader(Option<fn(TablePiece)>);

impl PieceReader {
    /// Creates a reader that calls `read` before each access to a piece.
    pub const fn new(read: fn(TablePiece)) -> Self {
        Self(Some(read))
    }

    /// Announces an access to the piece that `piece` names.
    #[inline]
    pub fn read(self, piece: impl FnOnce() -> TablePiece) {
        if let Some(read) = self.0 {
            read(piece());
        }
    }
}

/// The pieces that differ between two versions of a table.
#[derive(Clone, Debug, Default)]
pub struct ChangedPieces(HashSet<TablePiece, ContentHashBuilder>);

impl ChangedPieces {
    /// Returns whether a piece differs.
    pub fn contains(&self, piece: TablePiece) -> bool {
        self.0.contains(&piece)
    }

    /// Returns whether both versions are the same.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Adds a piece that differs.
    pub fn insert(&mut self, piece: TablePiece) {
        self.0.insert(piece);
    }

    /// Calls `changed` for each record that is new, removed or not the same according to `is_same`, and for both versions
    /// of the last ones. Their names can differ too.
    ///
    /// Both lists have the order of the IDs.
    pub fn compare<R, I: Ord>(
        &mut self,
        previous: &[R],
        current: &[R],
        id: impl Fn(&R) -> I,
        is_same: impl Fn(&R, &R) -> bool,
        mut changed: impl FnMut(&mut Self, &R),
    ) {
        let (mut previous, mut current) = (previous.iter().peekable(), current.iter().peekable());

        loop {
            let order = match (previous.peek(), current.peek()) {
                (Some(left), Some(right)) => id(left).cmp(&id(right)),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => return,
            };

            let left = previous.next_if(|_| order.is_le());
            let right = current.next_if(|_| order.is_ge());

            match (left, right) {
                (Some(left), Some(right)) if is_same(left, right) => {}
                (left, right) => {
                    for record in left.into_iter().chain(right) {
                        changed(self, record);
                    }
                }
            }
        }
    }
}

/// A part of a record that is a piece of its own, so a reader of the rest does not depend on it.
#[derive(Clone)]
pub struct ObservedPart<T> {
    value: T,
    piece: TablePiece,
    reader: PieceReader,
}

impl<T> ObservedPart<T> {
    /// Creates a part that nothing observes yet.
    pub const fn new(value: T, piece: TablePiece) -> Self {
        Self { value, piece, reader: PieceReader(None) }
    }

    /// Announces each access to the part to `reader`.
    pub const fn observe(&mut self, reader: PieceReader) {
        self.reader = reader;
    }

    /// Returns the part.
    #[inline]
    pub fn read(&self) -> &T {
        self.reader.read(|| self.piece);

        &self.value
    }
}

// Whoever prints a record reads all of it.
impl<T: fmt::Debug> fmt::Debug for ObservedPart<T> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.read().fmt(formatter)
    }
}

// The reader is no part of the content of a table.
impl<T: PartialEq> PartialEq for ObservedPart<T> {
    fn eq(&self, other: &Self) -> bool {
        self.value == other.value
    }
}

impl<T: Eq> Eq for ObservedPart<T> {}

impl<T: Hash> Hash for ObservedPart<T> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.value.hash(state);
    }
}

impl PartialEq for PieceReader {
    fn eq(&self, _other: &Self) -> bool {
        true
    }
}

impl Eq for PieceReader {}

impl Hash for PieceReader {
    fn hash<H: Hasher>(&self, _state: &mut H) {}
}

#[cfg(test)]
mod tests {
    use super::{ChangedPieces, TablePiece, TablePieceKind};

    #[test]
    fn pieces_of_different_kinds_differ() {
        let pieces = [TablePieceKind::Declaration, TablePieceKind::SymbolsOfKind]
            .into_iter()
            .flat_map(|kind| [0, 1, u32::MAX].map(|value| TablePiece::new(kind, value)))
            .collect::<std::collections::BTreeSet<_>>();

        assert_eq!(pieces.len(), 6);
    }

    #[test]
    fn a_comparison_finds_new_removed_and_changed_records() {
        let mut found = Vec::new();

        ChangedPieces::default().compare(
            &[(1, 'a'), (2, 'b'), (4, 'd'), (5, 'e')],
            &[(2, 'b'), (3, 'c'), (4, 'x'), (6, 'f')],
            |(id, _)| *id,
            |left, right| left == right,
            |_, (id, _)| found.push(*id),
        );

        assert_eq!(found, [1, 3, 4, 4, 5, 6]);
    }
}
