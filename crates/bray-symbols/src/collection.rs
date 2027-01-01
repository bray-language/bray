use bray_declarations::{DeclarationId, PieceReader, TablePiece, TablePieceKind};

use crate::allocator::{SourceSymbolIds, SymbolRole};
use crate::{AnySymbolId, SymbolId, SymbolKind};

/// Where the symbols of one provider are in its tables.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(crate) enum SymbolPositions {
    /// The symbols follow a first ID without large gaps.
    Following(SymbolId),
    /// The symbols of a source package follow the compiler-known ones.
    Source(SourceSymbolIds),
}

impl SymbolPositions {
    fn position(&self, symbol: SymbolId) -> Option<usize> {
        match self {
            Self::Following(first) => {
                let offset = symbol.raw().checked_sub(first.raw())?;

                Some(usize::try_from(offset).expect("supported hosts address 32-bit symbol IDs"))
            }
            Self::Source(ids) => ids.position(symbol),
        }
    }
}

/// One value for each symbol of a provider.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(crate) struct SymbolTable<T> {
    positions: SymbolPositions,
    values: Vec<T>,
}

impl<T: Default> SymbolTable<T> {
    pub(crate) const fn new(positions: SymbolPositions) -> Self {
        Self { positions, values: Vec::new() }
    }

    /// Creates a table that has the default value for `count` symbols.
    pub(crate) fn with_defaults(positions: SymbolPositions, count: usize) -> Self {
        let values = std::iter::repeat_with(T::default).take(count).collect();

        Self { positions, values }
    }

    pub(crate) fn get(&self, symbol: SymbolId) -> Option<&T> {
        self.values.get(self.positions.position(symbol)?)
    }

    /// Returns the value of a symbol, which starts out as the default value.
    pub(crate) fn entry(&mut self, symbol: SymbolId) -> &mut T {
        let position = self
            .positions
            .position(symbol)
            .unwrap_or_else(|| panic!("{symbol:?} has no place in {:?}", self.positions));

        if position >= self.values.len() {
            self.values.resize_with(position + 1, T::default);
        }

        &mut self.values[position]
    }

    /// Adds symbols behind the ones that the table has room for so far.
    pub(crate) fn extend_positions(&mut self, positions: SymbolPositions) {
        self.positions = positions;
    }

    pub(crate) const fn positions(&self) -> &SymbolPositions {
        &self.positions
    }

    pub(crate) fn into_values(self) -> impl Iterator<Item = T> {
        self.values.into_iter()
    }
}

/// Where the record of each symbol is, in the list of records for its kind.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(crate) struct RecordPositions {
    records: SymbolTable<Option<(AnySymbolId, u32)>>,
    /// Learns which symbols of a source package are read. All others stay the same for every version of the package.
    reader: PieceReader,
}

impl RecordPositions {
    pub(crate) fn new(positions: SymbolPositions) -> Self {
        Self {
            records: SymbolTable::new(positions),
            reader: PieceReader::default(),
        }
    }

    pub(crate) const fn observe(&mut self, reader: PieceReader) {
        self.reader = reader;
    }

    /// Announces an access to the piece that `piece` names, if it belongs to a symbol of the source package.
    #[inline]
    pub(crate) fn read(&self, symbol: SymbolId, piece: impl FnOnce(SymbolId) -> TablePiece) {
        if let SymbolPositions::Source(ids) = self.records.positions()
            && ids.contains(symbol)
        {
            self.reader.read(|| piece(symbol));
        }
    }

    /// Announces an access to a piece that belongs to no single symbol.
    #[inline]
    pub(crate) fn read_piece(&self, piece: impl FnOnce() -> TablePiece) {
        self.reader.read(piece);
    }

    /// Returns the IDs of the symbols in a source package.
    pub(crate) const fn source_ids(&self) -> &SourceSymbolIds {
        match self.records.positions() {
            SymbolPositions::Source(ids) => ids,
            SymbolPositions::Following(_) => panic!("only a source package has declarations"),
        }
    }

    /// Returns the symbol that a declaration of a source package makes. The symbol of a module is not one of them.
    pub(crate) fn symbol_for_declaration(&self, declaration: DeclarationId) -> Option<AnySymbolId> {
        let id = self.source_ids().of_declaration(declaration, SymbolRole::Declared);

        self.read(id, symbol_piece);

        let (symbol, _) = (*self.records.get(id)?)?;

        (symbol.kind() != SymbolKind::Module).then_some(symbol)
    }

    /// Adds all records of one kind and returns them as the list that [`Self::get`] reads.
    pub(crate) fn add<I: Into<AnySymbolId>, R>(&mut self, records: Vec<R>, id: impl Fn(&R) -> I) -> Box<[R]> {
        for (position, record) in (0..).zip(&records) {
            let id = id(record).into();

            *self.records.entry(id.symbol_id()) = Some((id, position));
        }

        records.into_boxed_slice()
    }

    /// Returns the record of a symbol from the records of its kind.
    pub(crate) fn get<'records, R>(&self, records: &'records [R], id: impl Into<AnySymbolId>) -> Option<&'records R> {
        let id = id.into();

        self.read(id.symbol_id(), symbol_piece);

        match self.records.get(id.symbol_id())? {
            Some((symbol, position)) if *symbol == id => records.get(usize::try_from(*position).ok()?),
            _ => None,
        }
    }
}

/// Names the record of a symbol.
pub(crate) const fn symbol_piece(symbol: SymbolId) -> TablePiece {
    TablePiece::new(TablePieceKind::Symbol, symbol.raw())
}

/// Names what a symbol contains.
pub(crate) const fn members_piece(symbol: SymbolId) -> TablePiece {
    TablePiece::new(TablePieceKind::SymbolMembers, symbol.raw())
}

#[cfg(test)]
mod tests {
    use super::{RecordPositions, SymbolPositions, SymbolTable};
    use crate::{FunctionSymbolId, StructSymbolId, SymbolId};

    #[test]
    fn records_are_found_only_by_the_id_of_their_symbol() {
        let function = |raw| FunctionSymbolId::from_symbol_id(SymbolId::new(raw));
        let mut positions = RecordPositions::new(SymbolPositions::Following(SymbolId::new(2)));

        let functions = positions.add(vec![(5, "later"), (2, "first")], |(raw, _)| function(*raw));
        let structs = positions.add(vec![3], |raw| StructSymbolId::from_symbol_id(SymbolId::new(*raw)));

        assert_eq!(positions.get(&functions, function(5)), Some(&(5, "later")));
        assert_eq!(positions.get(&functions, function(2)), Some(&(2, "first")));

        assert_eq!(
            positions.get(&structs, StructSymbolId::from_symbol_id(SymbolId::new(3))),
            Some(&3)
        );

        assert_eq!(positions.get(&functions, function(3)), None);
        assert_eq!(positions.get(&functions, function(4)), None);
        assert_eq!(positions.get(&functions, function(6)), None);
    }

    #[test]
    fn symbol_tables_start_at_their_first_symbol() {
        let mut table = SymbolTable::<u8>::new(SymbolPositions::Following(SymbolId::new(7)));

        *table.entry(SymbolId::new(9)) = 3;

        assert_eq!(table.get(SymbolId::new(6)), None);
        assert_eq!(table.get(SymbolId::new(7)), Some(&0));
        assert_eq!(table.get(SymbolId::new(9)), Some(&3));
        assert_eq!(table.get(SymbolId::new(10)), None);
    }
}
