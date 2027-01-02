use std::cmp::Ordering;
use std::marker::PhantomData;
use std::sync::Arc;

use super::children::ImportedChildren;
use super::keys::ImportedKeys;
use crate::{
    CallablePosition, ExactSymbolId, ExternalSymbolIdentity, ExternalSymbolKey, ImportedInterfaceId, InterfaceSymbolId,
    MemberVisibility, PackageIdentity, SymbolKind, SymbolName, SymbolOrigin, SymbolRelationshipKind,
};

/// One imported symbol identity record awaiting whole-surface validation.
///
/// A record becomes trusted semantic input only as part of a validated
/// [`ImportedPackageIdentitySurface`].
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct ImportedSymbolIdentityInput {
    identity: ExternalSymbolIdentity,
    container: Option<InterfaceSymbolId>,
    place: u32,
    visibility: MemberVisibility,
    is_trusted: bool,
    position: CallablePosition,
    allows_mutation: bool,
    parameter_name: Option<SymbolName>,
}

impl ImportedSymbolIdentityInput {
    /// Creates an immutable decoded identity record.
    ///
    /// The place counts the members of the container from zero, in the order of their declarations.
    pub const fn new(
        identity: ExternalSymbolIdentity,
        container: Option<InterfaceSymbolId>,
        place: u32,
        visibility: MemberVisibility,
    ) -> Self {
        Self {
            identity,
            container,
            place,
            visibility,
            is_trusted: false,
            position: CallablePosition::NamedOnly,
            allows_mutation: false,
            parameter_name: None,
        }
    }

    /// Sets the name of a generic parameter that its place identifies.
    pub fn with_parameter_name(mut self, name: SymbolName) -> Self {
        assert!(
            self.kind().is_generic_parameter() && self.identity.name().is_none(),
            "only a generic parameter that its place identifies has a name besides its identity: {self:?}"
        );

        self.parameter_name = Some(name);

        self
    }

    /// Marks a module as trusted.
    pub fn with_trust(mut self) -> Self {
        assert!(self.kind() == SymbolKind::Module, "only a module is trusted: {self:?}");

        self.is_trusted = true;

        self
    }

    /// Permits the mutation of a field after initialization.
    pub fn with_mutation(mut self) -> Self {
        assert!(self.kind().is_field(), "only a field permits mutation: {self:?}");

        self.allows_mutation = true;

        self
    }

    /// Sets how the construction of a variant may pass a payload field.
    pub fn with_position(mut self, position: CallablePosition) -> Self {
        assert!(
            self.kind() == SymbolKind::UnionPayloadField,
            "only a payload field has a call position: {self:?}"
        );

        self.position = position;

        self
    }

    /// Returns what identifies the symbol among the symbols of its container.
    pub const fn identity(&self) -> &ExternalSymbolIdentity {
        &self.identity
    }

    /// Returns the ordinary Bray symbol kind.
    pub const fn kind(&self) -> SymbolKind {
        self.identity.kind()
    }
}

/// One symbol identity from a validated imported package surface.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct ImportedSymbolIdentity {
    id: InterfaceSymbolId,
    input: ImportedSymbolIdentityInput,
}

impl ImportedSymbolIdentity {
    /// Returns the artifact-local symbol ID.
    pub const fn id(&self) -> InterfaceSymbolId {
        self.id
    }

    /// Returns what identifies the symbol among the symbols of its container.
    pub const fn identity(&self) -> &ExternalSymbolIdentity {
        &self.input.identity
    }

    /// Returns the name of the symbol. The name of a generic parameter can stand beside its identity.
    pub fn name(&self) -> Option<&SymbolName> {
        self.identity().name().or(self.input.parameter_name.as_ref())
    }

    /// Returns the ordinary Bray symbol kind.
    pub const fn kind(&self) -> SymbolKind {
        self.input.kind()
    }

    /// Returns the artifact-local semantic container.
    pub const fn container(&self) -> Option<InterfaceSymbolId> {
        self.input.container
    }

    /// Returns the position among the members of the container.
    pub const fn place(&self) -> u32 {
        self.input.place
    }

    /// Returns how the construction of a variant may pass a payload field.
    pub const fn position(&self) -> CallablePosition {
        self.input.position
    }

    /// Returns whether a field permits mutation after initialization.
    pub const fn allows_mutation(&self) -> bool {
        self.input.allows_mutation
    }

    /// Returns whether this is a trusted module.
    pub const fn is_trusted(&self) -> bool {
        self.input.is_trusted
    }

    /// Returns the declaration's accessibility at its own boundary.
    pub const fn visibility(&self) -> MemberVisibility {
        self.input.visibility
    }

    /// Returns the origin shared by every symbol constructed from this record.
    pub const fn origin(&self) -> SymbolOrigin {
        SymbolOrigin::Imported
    }

    /// Compares the keys of two symbols of one surface whose containers come before them.
    fn cmp_key(&self, other: &Self) -> Ordering {
        // The IDs of the containers have the order of their keys.
        self.identity()
            .cmp_with_owners(&self.container(), other.identity(), &other.container())
    }
}

/// Describes why decoded imported identity records cannot form a valid semantic surface.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum ImportedIdentitySurfaceError {
    /// The surface contains no package root.
    Empty,
    /// The symbol table is too large for compact interface IDs.
    SymbolCountOverflow,
    /// The first identity record is not the package root.
    MissingPackageRoot {
        /// The kind found at the package-root position.
        actual: SymbolKind,
    },
    /// The package root incorrectly names a semantic container.
    PackageRootHasContainer {
        /// The invalid container ID.
        container: InterfaceSymbolId,
    },
    /// The root names a package other than the surface package.
    PackageIdentityMismatch,
    /// The records are not in ascending order of their external keys, or two records share a key.
    NonCanonicalSymbolOrder {
        /// The previous record.
        previous: InterfaceSymbolId,
        /// The record that does not sort after `previous`.
        current: InterfaceSymbolId,
    },
    /// A non-root record has no semantic container.
    MissingContainer {
        /// The uncontained record.
        symbol: InterfaceSymbolId,
    },
    /// A record refers to a missing, later, or cyclic container.
    InvalidContainer {
        /// The contained record.
        symbol: InterfaceSymbolId,
        /// The invalid container ID.
        container: InterfaceSymbolId,
    },
    /// The container is of a kind that has no members of the record's kind.
    InvalidMember {
        /// The contained record.
        symbol: InterfaceSymbolId,
        /// The declared container ID.
        container: InterfaceSymbolId,
    },
    /// The members of a container do not have the places from zero without gaps.
    InvalidPlace {
        /// The record whose place is taken or too high.
        symbol: InterfaceSymbolId,
        /// The declared place.
        place: u32,
    },
}

/// An immutable, semantically validated imported package identity skeleton input.
///
/// Records use dense canonical interface IDs in ascending order of their external keys. Every
/// non-root record follows its semantic container, which makes containment acyclic and permits
/// deterministic single-pass mapping to compilation-local typed symbol IDs.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct ImportedPackageIdentitySurface {
    package: PackageIdentity,
    symbols: Arc<[ImportedSymbolIdentity]>,
    children: ImportedChildren,
    keys: ImportedKeys,
}

impl ImportedPackageIdentitySurface {
    /// Validates and publishes decoded identity records as an immutable semantic surface.
    pub fn try_new(
        package: PackageIdentity,
        symbols: impl IntoIterator<Item = ImportedSymbolIdentityInput>,
    ) -> Result<Self, ImportedIdentitySurfaceError> {
        let inputs: Vec<_> = symbols.into_iter().collect();

        if InterfaceSymbolId::try_from_index(inputs.len()).is_none() {
            return Err(ImportedIdentitySurfaceError::SymbolCountOverflow);
        }

        let symbols: Arc<[_]> = (0..)
            .map(InterfaceSymbolId::new)
            .zip(inputs)
            .map(|(id, input)| ImportedSymbolIdentity { id, input })
            .collect();

        validate_surface(&package, &symbols)?;

        let children = ImportedChildren::try_new(&symbols)?;
        let keys = ImportedKeys::new(symbols.len());

        Ok(Self { package, symbols, children, keys })
    }

    /// Returns the package identity declared by this surface.
    pub const fn package(&self) -> &PackageIdentity {
        &self.package
    }

    /// Returns the canonical package-root interface ID.
    pub const fn package_symbol_id(&self) -> InterfaceSymbolId {
        InterfaceSymbolId::new(0)
    }

    /// Returns every validated identity record in canonical interface order.
    pub fn symbols(&self) -> &[ImportedSymbolIdentity] {
        &self.symbols
    }

    /// Returns a validated identity record by its checked interface-local ID.
    pub fn symbol(&self, id: InterfaceSymbolId) -> Option<&ImportedSymbolIdentity> {
        id.to_index().and_then(|index| self.symbols.get(index))
    }

    /// Returns the symbols that a symbol contains, in the order of their places.
    pub fn children(&self, container: InterfaceSymbolId) -> &[InterfaceSymbolId] {
        self.children.of(container)
    }

    /// Returns the stable external key of a symbol. The key is made when something first asks for it.
    pub fn key(&self, symbol: InterfaceSymbolId) -> Option<&ExternalSymbolKey> {
        self.keys.get(self.symbol(symbol)?, self)
    }

    /// Returns the interface-local ID of the record with one exact external key.
    pub fn symbol_by_external_key(&self, key: &ExternalSymbolKey) -> Option<InterfaceSymbolId> {
        let container = match key.owner() {
            Some(owner) => Some(self.symbol_by_external_key(owner)?),
            None => None,
        };

        let index = self
            .symbols
            .binary_search_by(|symbol| {
                symbol
                    .identity()
                    .cmp_with_owners(&symbol.container(), key.identity(), &container)
            })
            .ok()?;

        Some(self.symbols[index].id())
    }

    /// Creates a category-typed imported semantic key when the symbol has the requested exact kind.
    pub fn symbol_semantic_key<I: ExactSymbolId>(
        &self,
        interface: ImportedInterfaceId,
        symbol: InterfaceSymbolId,
    ) -> Option<ImportedSemanticKey<I>> {
        let identity = self.symbol(symbol)?;

        if identity.kind() != I::KIND {
            return None;
        }

        Some(ImportedSemanticKey::from_validated(interface, symbol))
    }
}

/// A category-typed route to one imported symbol's semantic records.
///
/// `I` is the exact ordinary symbol ID type used in the consuming compilation.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct ImportedSemanticKey<I: ExactSymbolId> {
    interface: ImportedInterfaceId,
    symbol: InterfaceSymbolId,
    marker: PhantomData<fn() -> I>,
}

/// The compiled-interface address backing one imported symbol.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct ImportedSemanticAddress {
    interface: ImportedInterfaceId,
    symbol: InterfaceSymbolId,
}

impl ImportedSemanticAddress {
    /// Names one symbol of a loaded interface.
    pub const fn new(interface: ImportedInterfaceId, symbol: InterfaceSymbolId) -> Self {
        Self { interface, symbol }
    }

    /// Returns the loaded interface containing the symbol.
    pub const fn interface(self) -> ImportedInterfaceId {
        self.interface
    }

    /// Returns the symbol's interface-local identity.
    pub const fn symbol(self) -> InterfaceSymbolId {
        self.symbol
    }
}

impl<I: ExactSymbolId> ImportedSemanticKey<I> {
    /// Returns the loaded interface containing the symbol.
    pub const fn interface(self) -> ImportedInterfaceId {
        self.interface
    }

    /// Returns the symbol's interface-local identity.
    pub const fn symbol(self) -> InterfaceSymbolId {
        self.symbol
    }

    /// Returns the exact ordinary symbol kind expected from the decoded semantic record.
    pub const fn kind(self) -> SymbolKind {
        I::KIND
    }

    pub(crate) const fn from_validated(interface: ImportedInterfaceId, symbol: InterfaceSymbolId) -> Self {
        Self { interface, symbol, marker: PhantomData }
    }
}

impl<I: ExactSymbolId> From<ImportedSemanticKey<I>> for ImportedSemanticAddress {
    fn from(key: ImportedSemanticKey<I>) -> Self {
        Self::new(key.interface(), key.symbol())
    }
}

fn validate_surface(
    package: &PackageIdentity,
    symbols: &[ImportedSymbolIdentity],
) -> Result<(), ImportedIdentitySurfaceError> {
    let Some(root) = symbols.first() else {
        return Err(ImportedIdentitySurfaceError::Empty);
    };

    validate_package_root(package, root)?;

    for (previous, symbol) in symbols.iter().zip(&symbols[1..]) {
        validate_containment(symbol, symbols)?;

        if previous.cmp_key(symbol) != Ordering::Less {
            return Err(ImportedIdentitySurfaceError::NonCanonicalSymbolOrder {
                previous: previous.id(),
                current: symbol.id(),
            });
        }
    }

    Ok(())
}

fn validate_package_root(
    package: &PackageIdentity,
    root: &ImportedSymbolIdentity,
) -> Result<(), ImportedIdentitySurfaceError> {
    let ExternalSymbolIdentity::Package(identity) = root.identity() else {
        return Err(ImportedIdentitySurfaceError::MissingPackageRoot { actual: root.kind() });
    };

    if let Some(container) = root.container() {
        return Err(ImportedIdentitySurfaceError::PackageRootHasContainer { container });
    }

    if identity != package {
        return Err(ImportedIdentitySurfaceError::PackageIdentityMismatch);
    }

    Ok(())
}

fn validate_containment(
    symbol: &ImportedSymbolIdentity,
    symbols: &[ImportedSymbolIdentity],
) -> Result<(), ImportedIdentitySurfaceError> {
    let Some(container) = symbol.container() else {
        return Err(ImportedIdentitySurfaceError::MissingContainer { symbol: symbol.id() });
    };

    let container_symbol = container
        .to_index()
        .filter(|_| container < symbol.id())
        .and_then(|index| symbols.get(index))
        .ok_or(ImportedIdentitySurfaceError::InvalidContainer { symbol: symbol.id(), container })?;

    if !SymbolRelationshipKind::contains(container_symbol.kind(), symbol.kind()) {
        return Err(ImportedIdentitySurfaceError::InvalidMember { symbol: symbol.id(), container });
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::{
        ExternalDeclarationIdentity, ExternalSymbolIdentity, ExternalSymbolKey, FunctionSymbolId, ImportedInterfaceId,
        InterfaceSymbolId, MemberVisibility, ModulePathKey, PackageIdentity, PredicateSymbolId, SymbolKind, SymbolName,
        SymbolOrigin, SynthesizedSymbolRole,
    };

    use super::{ImportedIdentitySurfaceError, ImportedPackageIdentitySurface, ImportedSymbolIdentityInput};

    fn package_identity(value: &str) -> PackageIdentity {
        PackageIdentity::try_new(value).expect("test package identity must be valid")
    }

    fn package() -> ImportedSymbolIdentityInput {
        let identity = ExternalSymbolIdentity::Package(package_identity("example.package"));

        ImportedSymbolIdentityInput::new(identity, None, 0, MemberVisibility::Public)
    }

    fn module(name: &str, place: u32) -> ImportedSymbolIdentityInput {
        let path = ModulePathKey::try_new([name]).expect("test module path must be valid");

        member(ExternalSymbolIdentity::Module(path), 0, place)
    }

    fn function(name: &str, container: u32, place: u32) -> ImportedSymbolIdentityInput {
        let name = SymbolName::try_new(name).expect("test symbol name must be valid");

        let identity = ExternalSymbolIdentity::Declaration {
            kind: SymbolKind::Function,
            identity: ExternalDeclarationIdentity::Name(name),
        };

        member(identity, container, place)
    }

    fn receiver(container: u32) -> ImportedSymbolIdentityInput {
        let identity = ExternalSymbolIdentity::Synthesized {
            role: SynthesizedSymbolRole::ReceiverParameter,
            ordinal: None,
        };

        member(identity, container, 0)
    }

    fn member(identity: ExternalSymbolIdentity, container: u32, place: u32) -> ImportedSymbolIdentityInput {
        let container = Some(InterfaceSymbolId::new(container));

        ImportedSymbolIdentityInput::new(identity, container, place, MemberVisibility::Public)
    }

    fn surface(
        records: impl IntoIterator<Item = ImportedSymbolIdentityInput>,
    ) -> Result<ImportedPackageIdentitySurface, ImportedIdentitySurfaceError> {
        ImportedPackageIdentitySurface::try_new(package_identity("example.package"), records)
    }

    fn valid_surface() -> ImportedPackageIdentitySurface {
        surface([package(), module("example", 0), function("run", 1, 0)]).expect("the test surface must be valid")
    }

    #[test]
    fn valid_surfaces_are_immutable_and_deterministic() {
        let first = valid_surface();
        let second = valid_surface();

        assert!(first.key(InterfaceSymbolId::new(2)).is_some());
        assert_eq!(first, second);
        assert_eq!(first.symbols().len(), 3);

        let Some(function) = first.symbol(InterfaceSymbolId::new(2)) else {
            panic!("function identity must exist");
        };

        assert_eq!(function.id(), InterfaceSymbolId::new(2));
        assert_eq!(function.kind(), SymbolKind::Function);
        assert_eq!(function.origin(), SymbolOrigin::Imported);
    }

    #[test]
    fn semantic_keys_are_validated_and_category_typed() {
        let surface = valid_surface();
        let interface = ImportedInterfaceId::new(4);

        let function = surface.symbol_semantic_key::<FunctionSymbolId>(interface, InterfaceSymbolId::new(2));

        let Some(function) = function else {
            panic!("function identity must produce a function semantic key");
        };

        assert_eq!(function.interface(), interface);
        assert_eq!(function.symbol(), InterfaceSymbolId::new(2));
        assert_eq!(function.kind(), SymbolKind::Function);

        assert_eq!(
            surface.symbol_semantic_key::<PredicateSymbolId>(interface, InterfaceSymbolId::new(2)),
            None
        );
    }

    #[test]
    fn every_symbol_has_the_key_that_finds_it() {
        let surface = surface([
            package(),
            module("first", 1),
            module("second", 0),
            function("open", 1, 0),
            function("run", 1, 1),
            function("open", 2, 0),
            receiver(3),
            receiver(5),
        ])
        .expect("the test surface must be valid");

        let keys: Vec<_> = surface
            .symbols()
            .iter()
            .map(|symbol| surface.key(symbol.id()).expect("every symbol has a key"))
            .collect();

        assert!(keys.is_sorted_by(|left, right| left < right), "{keys:#?}");

        for (symbol, key) in surface.symbols().iter().zip(keys) {
            let owner = symbol.container().and_then(|container| surface.key(container));

            assert_eq!(key.identity(), symbol.identity());
            assert_eq!(key.owner(), owner);
            assert_eq!(surface.symbol_by_external_key(key), Some(symbol.id()));
        }

        let other = ExternalSymbolKey::package(package_identity("other.package"));
        let first = ModulePathKey::try_new(["first"]).expect("test module path must be valid");

        assert_eq!(surface.symbol_by_external_key(&other), None);

        assert_eq!(
            ExternalSymbolKey::module(other, first).and_then(|key| surface.symbol_by_external_key(&key)),
            None
        );

        assert_eq!(surface.key(InterfaceSymbolId::new(8)), None);
    }

    #[test]
    fn keys_that_do_not_ascend_are_rejected() {
        // The first name comes before the previous one, and the second repeats it.
        for name in ["early", "run"] {
            let records = [
                package(),
                module("example", 0),
                function("run", 1, 0),
                function(name, 1, 1),
            ];

            assert_eq!(
                surface(records),
                Err(ImportedIdentitySurfaceError::NonCanonicalSymbolOrder {
                    previous: InterfaceSymbolId::new(2),
                    current: InterfaceSymbolId::new(3),
                }),
                "{name}"
            );
        }
    }

    #[test]
    fn invalid_containment_is_rejected_without_indexing_panics() {
        for container in [2, 3, u32::MAX] {
            assert_eq!(
                surface([
                    package(),
                    module("example", 0),
                    function("run", container, 0)
                ]),
                Err(ImportedIdentitySurfaceError::InvalidContainer {
                    symbol: InterfaceSymbolId::new(2),
                    container: InterfaceSymbolId::new(container),
                })
            );
        }

        assert_eq!(
            surface([package(), function("run", 0, 0)]),
            Err(ImportedIdentitySurfaceError::InvalidMember {
                symbol: InterfaceSymbolId::new(1),
                container: InterfaceSymbolId::new(0),
            })
        );
    }

    #[test]
    fn only_the_first_symbol_is_a_root() {
        assert_eq!(surface([]), Err(ImportedIdentitySurfaceError::Empty));

        assert_eq!(
            surface([module("example", 0)]),
            Err(ImportedIdentitySurfaceError::MissingPackageRoot { actual: SymbolKind::Module })
        );

        assert_eq!(
            surface([package(), package()]),
            Err(ImportedIdentitySurfaceError::MissingContainer { symbol: InterfaceSymbolId::new(1) })
        );
    }

    #[test]
    fn the_members_of_a_container_take_every_place_from_zero() {
        let surface = |places: [u32; 3]| {
            let members = ["first", "second", "third"].into_iter().zip(places);
            let functions = members.map(|(name, place)| function(name, 1, place));

            surface([package(), module("example", 0)].into_iter().chain(functions))
        };

        let valid = surface([2, 0, 1]).expect("the places of the test members must be valid");

        assert_eq!(valid.children(InterfaceSymbolId::new(0)), [InterfaceSymbolId::new(1)]);
        assert_eq!(valid.children(InterfaceSymbolId::new(1)), [3, 4, 2].map(InterfaceSymbolId::new));
        assert_eq!(valid.children(InterfaceSymbolId::new(4)), []);
        assert_eq!(valid.children(InterfaceSymbolId::new(5)), []);

        for (places, symbol, place) in [
            ([0, 0, 1], 3, 0),
            ([0, 1, 3], 4, 3),
            ([0, u32::MAX, 1], 3, u32::MAX),
        ] {
            assert_eq!(
                surface(places),
                Err(ImportedIdentitySurfaceError::InvalidPlace { symbol: InterfaceSymbolId::new(symbol), place })
            );
        }
    }

    #[test]
    fn package_mismatches_are_rejected() {
        assert_eq!(
            ImportedPackageIdentitySurface::try_new(package_identity("other.package"), [package()]),
            Err(ImportedIdentitySurfaceError::PackageIdentityMismatch)
        );
    }

    #[test]
    fn imported_surfaces_and_semantic_keys_are_send_and_sync() {
        fn assert_send_sync<T: Send + Sync>() {}

        assert_send_sync::<ImportedPackageIdentitySurface>();
        assert_send_sync::<super::ImportedSemanticAddress>();
        assert_send_sync::<super::ImportedSemanticKey<FunctionSymbolId>>();
    }
}
