use crate::{AnySymbolId, ImportedInterfaceId, InterfaceSymbolId, PackageIdentity, SymbolKind, SymbolName};

/// Describes why validated interface surfaces cannot form one imported symbol skeleton.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ImportedSymbolSkeletonBuildError {
    /// Two inputs use the same loaded-interface handle.
    DuplicateInterface(ImportedInterfaceId),
    /// Two inputs define the same package identity.
    DuplicatePackage(PackageIdentity),
    /// The interfaces have more symbols than there are IDs for imported symbols.
    SymbolCapacityExceeded {
        /// The number of symbols in all interfaces.
        actual: u64,
        /// The number of IDs for imported symbols.
        maximum: u64,
    },
    /// The owner or the target of a lookup is missing from its interface surface.
    LookupSymbolOutOfBounds {
        /// Interface that should contain the symbol.
        interface: ImportedInterfaceId,
        /// Missing interface-local owner or target.
        symbol: InterfaceSymbolId,
    },
    /// A symbol that isn't a module re-exports a declaration.
    InvalidLookupOwner(AnySymbolId),
    /// A module re-exports a name that it already declares or re-exports.
    DuplicateLookupName {
        /// Remapped module.
        owner: AnySymbolId,
        /// Duplicate ordinary name.
        name: SymbolName,
    },
    /// An identity kind cannot be represented by a compilation-wide symbol ID.
    UnsupportedSymbolKind(SymbolKind),
    /// A typed record could not be built from the supplied relationship graph.
    InvalidRecordRelationships(AnySymbolId),
}
