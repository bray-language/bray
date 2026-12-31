use bray_base::SpacedNumbers;
use bray_declarations::{ContainerId, DeclarationId, DeclarationTable};

use crate::{SymbolGraphBuildError, SymbolId};

/// Gives the lowest IDs to the compiler-known symbols, without gaps.
pub(crate) struct CompilerKnownSymbolIds {
    next: SymbolId,
}

impl CompilerKnownSymbolIds {
    pub(crate) const fn new() -> Self {
        Self { next: SymbolId::FIRST }
    }

    pub(crate) fn next(&mut self) -> SymbolId {
        let id = self.next;

        self.next = SymbolId::new(id.raw() + 1);

        id
    }

    /// Returns the first ID behind the compiler-known symbols.
    pub(crate) const fn end(&self) -> SymbolId {
        self.next
    }
}

/// The IDs of the symbols in one source package, which follow the compiler-known symbols.
///
/// Every declaration has room for [`Self::ROLES`] symbols, so their IDs follow from its own. The parameters that an
/// implementation infers from its header have no declaration. Their IDs follow all others.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(crate) struct SourceSymbolIds {
    first: SymbolId,
    declarations: SpacedNumbers,
    /// The implementation of each inferred parameter.
    inferred_owners: Box<[SymbolId]>,
    inferred: SpacedNumbers,
}

/// What a symbol is for the declaration that its ID follows from.
#[derive(Clone, Copy)]
pub(crate) enum SymbolRole {
    Declared,
    Receiver,
    DefaultProvider,
}

impl SourceSymbolIds {
    const ROLES: u32 = 3;

    /// How far the first inferred parameter is behind the first symbol. The IDs of declarations stop before it.
    const INFERRED: u32 = Self::ROLES << DeclarationId::BITS;

    /// The compiler-known symbols leave room for this many bits before the imported symbols.
    const INFERRED_BITS: u32 = 30;

    /// Creates the IDs of the symbols that `declarations` make, from the first ID behind the compiler-known symbols.
    pub(crate) fn new(first: SymbolId, declarations: &DeclarationTable) -> Result<Self, SymbolGraphBuildError> {
        // The IDs share their numbers with the table.
        let declarations = declarations.declaration_numbers().clone();
        let end = declarations.iter().last().unwrap_or_default();

        if end >= 1 << DeclarationId::BITS {
            return Err(SymbolGraphBuildError::SymbolCapacityExceeded { index: declarations.iter().len() });
        }

        Ok(Self {
            first,
            declarations,
            inferred_owners: Box::default(),
            inferred: SpacedNumbers::new(0, Self::INFERRED_BITS),
        })
    }

    /// Returns whether a symbol belongs to the source package or could belong to it.
    pub(crate) const fn contains(&self, symbol: SymbolId) -> bool {
        symbol.raw() >= self.first.raw() && symbol.raw() < SymbolId::FIRST_IMPORTED.raw()
    }

    /// Returns the ID of the package. No declaration has the number zero.
    pub(crate) const fn package(&self) -> SymbolId {
        self.first
    }

    /// Returns the ID of the module with a container. The declaration of a module has no symbol of its own.
    pub(crate) const fn module(&self, container: ContainerId) -> SymbolId {
        self.of_number(container.raw(), SymbolRole::Declared)
    }

    pub(crate) const fn of_declaration(&self, declaration: DeclarationId, role: SymbolRole) -> SymbolId {
        self.of_number(declaration.raw(), role)
    }

    const fn of_number(&self, number: u32, role: SymbolRole) -> SymbolId {
        SymbolId::new(self.first.raw() + number * Self::ROLES + role as u32)
    }

    /// Adds the inferred parameters, each with its implementation. A parameter that `previous` has too keeps its ID.
    pub(crate) fn add_inferred(
        &mut self,
        owners: Box<[SymbolId]>,
        previous: Option<&Self>,
    ) -> Result<(), SymbolGraphBuildError> {
        if owners.len() >= 1 << Self::INFERRED_BITS {
            return Err(SymbolGraphBuildError::SymbolCapacityExceeded { index: owners.len() });
        }

        self.inferred = match previous {
            Some(previous) => SpacedNumbers::continued(
                inferred_keys(&previous.inferred_owners).zip(previous.inferred.iter()),
                inferred_keys(&owners),
                Self::INFERRED_BITS,
            ),
            None => SpacedNumbers::new(owners.len(), Self::INFERRED_BITS),
        };

        self.inferred_owners = owners;

        Ok(())
    }

    /// Returns the ID of the inferred parameter at `position`.
    pub(crate) fn inferred(&self, position: usize) -> SymbolId {
        SymbolId::new(self.first.raw() + Self::INFERRED + self.inferred.number(position))
    }

    /// Returns the place of a source or compiler-known symbol in a table that has no large gaps.
    pub(crate) fn position(&self, symbol: SymbolId) -> Option<usize> {
        let Some(offset) = symbol.raw().checked_sub(self.first.raw()) else {
            return symbol.to_index();
        };

        let position = if let Some(number) = offset.checked_sub(Self::INFERRED) {
            (self.declarations.iter().len() + 1) * Self::ROLES as usize + self.inferred.position(number)?
        } else {
            let declaration = match offset / Self::ROLES {
                0 => 0,
                number => self.declarations.position(number)? + 1,
            };

            declaration * Self::ROLES as usize + (offset % Self::ROLES) as usize
        };

        Some(self.first.to_index()? + position)
    }
}

/// Names each inferred parameter by its implementation and its place among the parameters of it.
fn inferred_keys(owners: &[SymbolId]) -> impl Iterator<Item = (SymbolId, usize)> + '_ {
    owners
        .chunk_by(|left, right| left == right)
        .flat_map(|parameters| parameters.iter().copied().enumerate())
        .map(|(ordinal, owner)| (owner, ordinal))
}

#[cfg(test)]
mod tests {
    use bray_declarations::DeclarationId;

    use super::{SourceSymbolIds, SymbolRole};
    use crate::SymbolId;

    fn ids(first: u32, source: &str) -> SourceSymbolIds {
        SourceSymbolIds::new(SymbolId::new(first), &crate::test_support::declaration_table(&[source]))
            .expect("the declarations of a small source have symbols")
    }

    #[test]
    fn every_symbol_has_a_position_of_its_own() {
        let mut ids = ids(5, "module app; func first() {} func second() {}");

        ids.add_inferred([1, 1, 2].map(SymbolId::new).into(), None)
            .expect("three parameters have IDs");

        let declared = ids.declarations.iter().map(DeclarationId::new).flat_map(|declaration| {
            [
                SymbolRole::Declared,
                SymbolRole::Receiver,
                SymbolRole::DefaultProvider,
            ]
            .map(|role| ids.of_declaration(declaration, role))
        });

        let symbols = (0..5)
            .map(SymbolId::new)
            .chain([ids.package()])
            .chain(declared)
            .chain((0..3).map(|position| ids.inferred(position)))
            .collect::<Vec<_>>();

        assert!(symbols.is_sorted_by(|left, right| left < right));
        assert!(symbols.iter().all(|symbol| *symbol < SymbolId::FIRST_IMPORTED));

        let positions = symbols
            .iter()
            .map(|symbol| ids.position(*symbol).expect("each symbol has a position"))
            .collect::<Vec<_>>();

        assert!(positions.is_sorted_by(|left, right| left < right));
        assert!(positions.iter().all(|position| *position < symbols.len() + 2));

        assert_eq!(ids.position(SymbolId::FIRST_IMPORTED), None);
    }

    #[test]
    fn the_highest_source_symbols_stop_before_the_imported_ones() {
        let ids = ids(1 << 20, "module app;");
        let last = DeclarationId::new((1 << DeclarationId::BITS) - 1);
        let last = ids.of_declaration(last, SymbolRole::DefaultProvider);

        assert_eq!(last.raw() + 1, ids.first.raw() + SourceSymbolIds::INFERRED);

        let end = ids.first.raw() + SourceSymbolIds::INFERRED + (1 << SourceSymbolIds::INFERRED_BITS);

        assert!(end <= SymbolId::FIRST_IMPORTED.raw());
    }

    #[test]
    fn inferred_parameters_keep_their_ids() {
        let source = "module app;";
        let mut before = ids(5, source);
        let mut after = ids(5, source);

        before
            .add_inferred([1, 2, 2].map(SymbolId::new).into(), None)
            .expect("three parameters have IDs");

        after
            .add_inferred([1, 1, 2, 2, 3].map(SymbolId::new).into(), Some(&before))
            .expect("five parameters have IDs");

        assert_eq!(
            [0, 2, 3].map(|position| after.inferred(position)),
            [0, 1, 2].map(|position| before.inferred(position))
        );
    }
}
