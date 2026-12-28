use crate::{AnySymbolId, SymbolId};

/// One value for each symbol, for symbols whose IDs follow a first ID without large gaps.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(crate) struct SymbolTable<T> {
    first: SymbolId,
    values: Vec<T>,
}

impl<T: Default> SymbolTable<T> {
    pub(crate) const fn new(first: SymbolId) -> Self {
        Self { first, values: Vec::new() }
    }

    pub(crate) fn get(&self, symbol: SymbolId) -> Option<&T> {
        self.values.get(self.position(symbol)?)
    }

    /// Returns the value of a symbol, which starts out as the default value.
    pub(crate) fn entry(&mut self, symbol: SymbolId) -> &mut T {
        let position = self
            .position(symbol)
            .expect("a symbol table must start at the lowest ID of its symbols");

        if position >= self.values.len() {
            self.values.resize_with(position + 1, T::default);
        }

        &mut self.values[position]
    }

    pub(crate) fn into_values(self) -> impl Iterator<Item = T> {
        self.values.into_iter()
    }

    fn position(&self, symbol: SymbolId) -> Option<usize> {
        let offset = symbol.raw().checked_sub(self.first.raw())?;

        Some(usize::try_from(offset).expect("supported hosts address 32-bit symbol IDs"))
    }
}

/// Where the record of each symbol is, in the list of records for its kind.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(crate) struct RecordPositions(SymbolTable<Option<(AnySymbolId, usize)>>);

impl RecordPositions {
    /// Creates the positions for symbols that are numbered from the given ID.
    pub(crate) const fn new(first: SymbolId) -> Self {
        Self(SymbolTable::new(first))
    }

    /// Adds all records of one kind and returns them as the list that [`Self::get`] reads.
    pub(crate) fn add<I: Into<AnySymbolId>, R>(&mut self, records: Vec<R>, id: impl Fn(&R) -> I) -> Box<[R]> {
        for (position, record) in records.iter().enumerate() {
            let id = id(record).into();

            *self.0.entry(id.symbol_id()) = Some((id, position));
        }

        records.into_boxed_slice()
    }

    /// Returns the record of a symbol from the records of its kind.
    pub(crate) fn get<'records, R>(&self, records: &'records [R], id: impl Into<AnySymbolId>) -> Option<&'records R> {
        let id = id.into();

        match self.0.get(id.symbol_id())? {
            Some((symbol, position)) if *symbol == id => records.get(*position),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{RecordPositions, SymbolTable};
    use crate::{FunctionSymbolId, StructSymbolId, SymbolId};

    #[test]
    fn records_are_found_only_by_the_id_of_their_symbol() {
        let function = |raw| FunctionSymbolId::from_symbol_id(SymbolId::new(raw));
        let mut positions = RecordPositions::new(SymbolId::new(2));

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
        let mut table = SymbolTable::<u8>::new(SymbolId::new(7));

        *table.entry(SymbolId::new(9)) = 3;

        assert_eq!(table.get(SymbolId::new(6)), None);
        assert_eq!(table.get(SymbolId::new(7)), Some(&0));
        assert_eq!(table.get(SymbolId::new(9)), Some(&3));
        assert_eq!(table.get(SymbolId::new(10)), None);
    }
}
