use std::collections::BTreeMap;

use crate::{
    AnySymbolId, ExternalSymbolKey, ImportedInterfaceId, ImportedPackageIdentitySurface, ImportedSemanticAddress,
    ImportedSymbolIdentity, ImportedSymbolSkeletonBuildError, ImportedSymbolSkeletonInput, InterfaceSymbolId, SymbolId,
};

/// One loaded package surface. Its symbols have consecutive IDs in the order of their keys.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(super) struct ImportedSurface {
    interface: ImportedInterfaceId,
    first: SymbolId,
    symbols: ImportedPackageIdentitySurface,
}

impl ImportedSurface {
    pub(super) const fn interface(&self) -> ImportedInterfaceId {
        self.interface
    }

    /// Returns the symbols in the order of their IDs.
    pub(super) fn symbols(&self) -> impl Iterator<Item = (AnySymbolId, &ImportedSymbolIdentity)> {
        self.symbols.symbols().iter().map(|identity| (self.id(identity), identity))
    }

    /// Returns a symbol that the validated surface refers to within itself.
    pub(super) fn contained(&self, symbol: InterfaceSymbolId) -> AnySymbolId {
        self.symbol(symbol)
            .expect("a validated interface surface refers only to its own symbols")
    }

    fn symbol(&self, symbol: InterfaceSymbolId) -> Option<AnySymbolId> {
        self.symbols.symbol(symbol).map(|identity| self.id(identity))
    }

    fn id(&self, identity: &ImportedSymbolIdentity) -> AnySymbolId {
        AnySymbolId::from_kind(identity.kind(), SymbolId::new(self.first.raw() + identity.id().raw()))
            .expect("every kind of symbol in a surface is supported")
    }
}

/// The loaded package surfaces in the order of their package identities.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(crate) struct ImportedSurfaces {
    surfaces: Box<[ImportedSurface]>,
    positions: BTreeMap<ImportedInterfaceId, usize>,
}

impl ImportedSurfaces {
    /// Assigns the symbol IDs of `inputs`, which are in the order of their package identities.
    pub(super) fn new(inputs: &[ImportedSymbolSkeletonInput]) -> Result<Self, ImportedSymbolSkeletonBuildError> {
        let actual = inputs.iter().map(|input| input.symbols().symbols().len() as u64).sum();

        if actual > SymbolId::IMPORTED_CAPACITY {
            return Err(ImportedSymbolSkeletonBuildError::SymbolCapacityExceeded {
                actual,
                maximum: SymbolId::IMPORTED_CAPACITY,
            });
        }

        for identity in inputs.iter().flat_map(|input| input.symbols().symbols()) {
            if AnySymbolId::from_kind(identity.kind(), SymbolId::FIRST_IMPORTED).is_none() {
                return Err(ImportedSymbolSkeletonBuildError::UnsupportedSymbolKind(identity.kind()));
            }
        }

        let mut first = SymbolId::FIRST_IMPORTED.raw();

        let surfaces = inputs
            .iter()
            .map(|input| {
                let surface = ImportedSurface {
                    interface: input.interface(),
                    first: SymbolId::new(first),
                    // The symbols are Arc-backed.
                    symbols: input.symbols().clone(),
                };

                first += input.symbols().symbols().len() as u32;

                surface
            })
            .collect::<Box<[_]>>();

        let positions = surfaces
            .iter()
            .enumerate()
            .map(|(position, surface)| (surface.interface, position))
            .collect();

        Ok(Self { surfaces, positions })
    }

    pub(super) fn iter(&self) -> std::slice::Iter<'_, ImportedSurface> {
        self.surfaces.iter()
    }

    /// Returns the identity of a symbol, or `None` if no interface contains it.
    pub(super) fn identity(&self, symbol: AnySymbolId) -> Option<&ImportedSymbolIdentity> {
        let symbol = symbol.symbol_id();
        let following = self.surfaces.partition_point(|surface| surface.first <= symbol);
        let surface = &self.surfaces[following.checked_sub(1)?];

        surface
            .symbols
            .symbol(InterfaceSymbolId::new(symbol.raw() - surface.first.raw()))
    }

    pub(super) fn symbol(&self, address: ImportedSemanticAddress) -> Option<AnySymbolId> {
        self.surfaces[*self.positions.get(&address.interface())?].symbol(address.symbol())
    }

    pub(super) fn symbol_by_external_key(&self, key: &ExternalSymbolKey) -> Option<AnySymbolId> {
        let position = self
            .surfaces
            .binary_search_by(|surface| surface.symbols.package().cmp(key.package_identity()))
            .ok()?;

        let surface = &self.surfaces[position];

        surface.symbol(surface.symbols.symbol_by_external_key(key)?)
    }
}
