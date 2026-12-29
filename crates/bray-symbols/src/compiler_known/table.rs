use crate::AnySymbolId;

/// What some compiler-known symbols have, found by symbol.
///
/// A compilation gives compiler-known symbols its first IDs, so the table stays short and answers without a search.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(super) struct KnownSymbolTable<T> {
    entries: Box<[Option<(AnySymbolId, T)>]>,
}

impl<T> KnownSymbolTable<T> {
    pub(super) fn get(&self, symbol: AnySymbolId) -> Option<&T> {
        let (known, value) = self.entries.get(symbol.symbol_id().to_index()?)?.as_ref()?;

        (*known == symbol).then_some(value)
    }

    /// Returns the values in the order of their symbols.
    pub(super) fn values(&self) -> impl Iterator<Item = &T> {
        self.entries.iter().flatten().map(|(_, value)| value)
    }
}

impl<T> FromIterator<(AnySymbolId, T)> for KnownSymbolTable<T> {
    fn from_iter<I: IntoIterator<Item = (AnySymbolId, T)>>(values: I) -> Self {
        let mut entries = Vec::new();

        for (symbol, value) in values {
            let index = symbol
                .symbol_id()
                .to_index()
                .expect("a compiler-known symbol has one of the first IDs");

            if entries.len() <= index {
                entries.resize_with(index + 1, || None);
            }

            entries[index] = Some((symbol, value));
        }

        Self { entries: entries.into() }
    }
}

#[cfg(test)]
mod tests {
    use super::KnownSymbolTable;
    use crate::{AnySymbolId, StructSymbolId, SymbolId, UnionSymbolId};

    #[test]
    fn a_table_finds_only_its_own_symbols() {
        let structure = |id| AnySymbolId::from(StructSymbolId::from_symbol_id(SymbolId::new(id)));
        let table = KnownSymbolTable::from_iter([(structure(5), "five"), (structure(2), "two")]);

        assert_eq!(table.get(structure(2)), Some(&"two"));
        assert_eq!(table.get(structure(5)), Some(&"five"));
        assert_eq!(table.get(structure(3)), None);
        assert_eq!(table.get(structure(u32::MAX)), None);
        assert_eq!(table.get(UnionSymbolId::from_symbol_id(SymbolId::new(2)).into()), None);
    }
}
