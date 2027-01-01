use std::collections::BTreeMap;

/// The values of one interface table: all of them, or those that one query selected. A selected value keeps the ID
/// that it has in the whole table.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(crate) struct ValueTable<T> {
    /// The IDs of the selected values in ascending order, or nothing when the table holds every value.
    selected: Option<Vec<u32>>,
    values: Vec<T>,
}

impl<T> ValueTable<T> {
    /// Creates a table that holds only the values with these IDs.
    pub(crate) fn from_selected(values: BTreeMap<u32, T>) -> Self {
        let (selected, values) = values.into_iter().unzip();

        Self { selected: Some(selected), values }
    }

    /// Creates a table with a value for each ID of this table.
    pub(crate) fn with_ids<U: Clone>(&self, value: U) -> ValueTable<U> {
        ValueTable {
            selected: self.selected.clone(),
            values: vec![value; self.values.len()],
        }
    }

    /// Replaces every value.
    pub(crate) fn map<U>(self, map: impl FnMut(T) -> U) -> ValueTable<U> {
        ValueTable {
            selected: self.selected,
            values: self.values.into_iter().map(map).collect(),
        }
    }

    /// Replaces every value, or returns nothing when one of them has no replacement.
    pub(crate) fn try_map<U>(self, map: impl FnMut(T) -> Option<U>) -> Option<ValueTable<U>> {
        Some(ValueTable {
            selected: self.selected,
            values: self.values.into_iter().map(map).collect::<Option<_>>()?,
        })
    }

    /// Returns whether the table holds only the values that one query selected.
    pub(crate) const fn is_selection(&self) -> bool {
        self.selected.is_some()
    }

    /// Returns the IDs of the values in ascending order.
    pub(crate) fn ids(&self) -> impl Iterator<Item = u32> {
        let selected = self.selected.as_deref();

        (0..self.values.len()).map(move |index| match selected {
            Some(selected) => selected[index],
            None => u32::try_from(index).expect("the values of an interface table have u32 IDs"),
        })
    }

    /// Returns the value with an ID.
    pub(crate) fn get(&self, id: u32) -> Option<&T> {
        self.values.get(self.position(id)?)
    }

    /// Returns where the value with an ID lies among the values that the table holds.
    pub(crate) fn position(&self, id: u32) -> Option<usize> {
        match &self.selected {
            Some(selected) => selected.binary_search(&id).ok(),
            None => usize::try_from(id).ok().filter(|index| *index < self.values.len()),
        }
    }

    /// Returns the values in the order of their IDs.
    pub(crate) fn values(&self) -> &[T] {
        &self.values
    }

    /// Returns the values in the order of their IDs for a change.
    pub(crate) fn values_mut(&mut self) -> &mut [T] {
        &mut self.values
    }

    pub(crate) fn iter(&self) -> std::slice::Iter<'_, T> {
        self.values.iter()
    }

    pub(crate) const fn len(&self) -> usize {
        self.values.len()
    }
}

impl<T> Default for ValueTable<T> {
    fn default() -> Self {
        Self { selected: None, values: Vec::new() }
    }
}

/// Collects every value of a table.
impl<T> FromIterator<T> for ValueTable<T> {
    fn from_iter<I: IntoIterator<Item = T>>(values: I) -> Self {
        Self {
            selected: None,
            values: values.into_iter().collect(),
        }
    }
}

impl<'table, T> IntoIterator for &'table ValueTable<T> {
    type Item = &'table T;
    type IntoIter = std::slice::Iter<'table, T>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::ValueTable;

    #[test]
    fn selected_values_keep_their_ids() {
        let table = ValueTable::from_selected(BTreeMap::from([(7, 'b'), (2, 'a')]));

        assert_eq!(table.values(), ['a', 'b']);
        assert_eq!([2, 7].map(|id| table.get(id)), [Some(&'a'), Some(&'b')]);

        // IDs between, before and after the selected ones are missing, also those below the number of values.
        assert_eq!([0, 1, 3, 8].map(|id| table.get(id)), [None; 4]);

        let numbers = table.with_ids(0).try_map(|value| Some(value + 1)).expect("every value maps");

        assert_eq!(numbers.get(7), Some(&1));
        assert_eq!(numbers.get(1), None);
    }

    #[test]
    fn complete_tables_number_their_values() {
        let table = ["a", "b"].into_iter().collect::<ValueTable<_>>();

        assert_eq!([0, 1, 2].map(|id| table.get(id)), [Some(&"a"), Some(&"b"), None]);
        assert!(!table.is_selection());
    }
}
