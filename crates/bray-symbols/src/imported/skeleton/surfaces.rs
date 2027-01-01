use std::collections::BTreeMap;
use std::sync::Arc;

use crate::relationship::{OverloadRelationships, RelationshipSource};
use crate::{
    AnySymbolId, CallablePosition, ExternalSymbolIdentity, ExternalSymbolKey, ImportedInterfaceId, ImportedOverloadArm,
    ImportedPackageIdentitySurface, ImportedSemanticAddress, ImportedSymbolIdentity, ImportedSymbolSkeletonBuildError,
    ImportedSymbolSkeletonInput, InterfaceSymbolId, PackageIdentity, RuntimeDefaultPresence, SymbolId, SymbolKey,
    SymbolRootKey,
};

/// One loaded package surface. Its symbols have consecutive IDs in the order of their keys.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(super) struct ImportedSurface {
    interface: ImportedInterfaceId,
    first: SymbolId,
    symbols: ImportedPackageIdentitySurface,
    overload_arms: Arc<[ImportedOverloadArm]>,
}

impl ImportedSurface {
    pub(super) const fn interface(&self) -> ImportedInterfaceId {
        self.interface
    }

    pub(super) const fn package(&self) -> &PackageIdentity {
        self.symbols.package()
    }

    /// Returns the key of a symbol in the compilation that imports the surface.
    pub(super) fn key(&self, identity: &ImportedSymbolIdentity) -> SymbolKey {
        match identity.identity() {
            ExternalSymbolIdentity::Package(package) => SymbolKey::package(package.clone()),
            ExternalSymbolIdentity::Module(path) => {
                SymbolKey::module(SymbolRootKey::Package(self.package().clone()), path.clone())
            }
            ExternalSymbolIdentity::Declaration { .. } | ExternalSymbolIdentity::Synthesized { .. } => {
                let key = self.symbols.key(identity.id());

                SymbolKey::external(key.expect("the surface contains its own symbol").clone())
            }
        }
    }

    /// Returns a symbol that the validated surface refers to within itself.
    pub(super) fn contained(&self, symbol: InterfaceSymbolId) -> AnySymbolId {
        self.symbol(symbol)
            .expect("a validated interface surface refers only to its own symbols")
    }

    fn root(&self) -> AnySymbolId {
        self.contained(self.symbols.package_symbol_id())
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
                    // The symbols and the arms are Arc-backed.
                    symbols: input.symbols().clone(),
                    overload_arms: Arc::clone(input.overload_arms()),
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

    /// Returns how many symbols all packages have.
    pub(super) fn symbol_count(&self) -> usize {
        self.surfaces.iter().map(|surface| surface.symbols.symbols().len()).sum()
    }

    /// Returns the IDs of all symbols by package and then by external key.
    pub(super) fn symbols(&self) -> impl Iterator<Item = AnySymbolId> {
        self.surfaces
            .iter()
            .flat_map(|surface| surface.symbols.symbols().iter().map(|identity| surface.id(identity)))
    }

    /// Returns the root symbols of the packages.
    pub(super) fn packages(&self) -> impl Iterator<Item = AnySymbolId> {
        self.surfaces.iter().map(ImportedSurface::root)
    }

    /// Returns the root symbol of one package.
    pub(super) fn package(&self, package: &PackageIdentity) -> Option<AnySymbolId> {
        self.by_package(package).map(ImportedSurface::root)
    }

    /// Returns the identity of a symbol with the surface that contains it, or `None` if no interface contains it.
    pub(super) fn find(&self, symbol: SymbolId) -> Option<(&ImportedSurface, &ImportedSymbolIdentity)> {
        let following = self.surfaces.partition_point(|surface| surface.first <= symbol);
        let surface = &self.surfaces[following.checked_sub(1)?];

        let identity = surface
            .symbols
            .symbol(InterfaceSymbolId::new(symbol.raw() - surface.first.raw()))?;

        Some((surface, identity))
    }

    pub(super) fn symbol(&self, address: ImportedSemanticAddress) -> Option<AnySymbolId> {
        self.surfaces[*self.positions.get(&address.interface())?].symbol(address.symbol())
    }

    pub(super) fn symbol_by_external_key(&self, key: &ExternalSymbolKey) -> Option<AnySymbolId> {
        let surface = self.by_package(key.package_identity())?;

        surface.symbol(surface.symbols.symbol_by_external_key(key)?)
    }

    fn by_package(&self, package: &PackageIdentity) -> Option<&ImportedSurface> {
        let position = self
            .surfaces
            .binary_search_by(|surface| surface.symbols.package().cmp(package))
            .ok()?;

        Some(&self.surfaces[position])
    }
}

impl ImportedSurfaces {
    /// Returns the symbols that a symbol contains, with the providers of defaults.
    fn children(&self, owner: AnySymbolId) -> impl Iterator<Item = AnySymbolId> {
        self.find(owner.symbol_id()).into_iter().flat_map(|(surface, identity)| {
            let children = surface.symbols.children(identity.id()).iter();

            children.map(|child| surface.contained(*child))
        })
    }
}

impl RelationshipSource for ImportedSurfaces {
    fn members(&self, owner: AnySymbolId) -> impl Iterator<Item = AnySymbolId> {
        self.children(owner).filter(|child| !child.kind().is_default_provider())
    }

    fn owner(&self, member: AnySymbolId) -> Option<AnySymbolId> {
        let (surface, identity) = self.find(member.symbol_id())?;

        identity.container().map(|container| surface.contained(container))
    }

    fn allows_mutation(&self, field: AnySymbolId) -> bool {
        self.find(field.symbol_id())
            .is_some_and(|(_, identity)| identity.allows_mutation())
    }

    fn position(&self, field: AnySymbolId) -> CallablePosition {
        self.find(field.symbol_id())
            .map_or(CallablePosition::NamedOnly, |(_, identity)| identity.position())
    }

    fn default_provider(&self, member: AnySymbolId) -> Option<AnySymbolId> {
        self.children(member).find(|child| child.kind().is_default_provider())
    }

    /// An imported default has no syntax, only its provider.
    fn runtime_default(&self, member: AnySymbolId) -> RuntimeDefaultPresence {
        match self.default_provider(member) {
            Some(_) => RuntimeDefaultPresence::Present,
            None => RuntimeDefaultPresence::Absent,
        }
    }

    fn overload_arms(&self, overload: AnySymbolId) -> OverloadRelationships {
        let arms = self.find(overload.symbol_id()).into_iter().flat_map(|(surface, identity)| {
            let arms = &surface.overload_arms;
            let start = arms.partition_point(|arm| arm.overload() < identity.id());

            arms[start..]
                .iter()
                .take_while(|arm| arm.overload() == identity.id())
                .map(|arm| surface.contained(arm.arm()))
        });

        OverloadRelationships { arm_syntax: Box::default(), arms: arms.collect() }
    }
}
