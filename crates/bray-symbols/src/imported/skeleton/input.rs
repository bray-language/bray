use std::sync::Arc;

use bray_base::shared_slice;

use crate::{
    CallablePosition, ImportedInterfaceId, ImportedPackageIdentitySurface, ImportedSemanticAddress, InterfaceSymbolId,
    MemberVisibility, SymbolName, SymbolRelationshipKind,
};

/// One ordered typed relationship between interface-local symbols.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct SymbolRelationship {
    kind: SymbolRelationshipKind,
    owner: InterfaceSymbolId,
    // The members of an owner stay in the order of their declarations.
    ordinal: u32,
    member: InterfaceSymbolId,
    position: CallablePosition,
    allows_mutation: bool,
}

impl SymbolRelationship {
    /// Creates one owner-relative typed relationship.
    pub const fn new(
        kind: SymbolRelationshipKind,
        owner: InterfaceSymbolId,
        member: InterfaceSymbolId,
        ordinal: u32,
    ) -> Self {
        Self {
            kind,
            owner,
            member,
            ordinal,
            position: CallablePosition::NamedOnly,
            allows_mutation: false,
        }
    }

    /// Marks the related field as permitting mutation after initialization.
    pub const fn with_mutation(mut self) -> Self {
        self.allows_mutation = true;

        self
    }

    /// Sets the related payload field's call-position permission.
    pub const fn with_position(mut self, position: CallablePosition) -> Self {
        self.position = position;

        self
    }

    /// Returns the relationship category.
    pub const fn kind(self) -> SymbolRelationshipKind {
        self.kind
    }

    /// Returns the interface-local owner.
    pub const fn owner(self) -> InterfaceSymbolId {
        self.owner
    }

    /// Returns the interface-local member.
    pub const fn member(self) -> InterfaceSymbolId {
        self.member
    }

    /// Returns the owner-relative position.
    pub const fn ordinal(self) -> u32 {
        self.ordinal
    }

    /// Returns the related payload field's call-position permission.
    pub const fn position(self) -> CallablePosition {
        self.position
    }

    /// Returns whether the related field permits mutation after initialization.
    pub const fn allows_mutation(self) -> bool {
        self.allows_mutation
    }
}

/// One exported ordinary-name edge with the interface that defines its target.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct ImportedLookupEdge {
    owner: InterfaceSymbolId,
    name: SymbolName,
    target: ImportedSemanticAddress,
    visibility: MemberVisibility,
}

impl ImportedLookupEdge {
    /// Creates one imported ordinary-name edge.
    pub const fn new(
        owner: InterfaceSymbolId,
        name: SymbolName,
        target: ImportedSemanticAddress,
        visibility: MemberVisibility,
    ) -> Self {
        Self { owner, name, target, visibility }
    }

    /// Returns the interface-local lookup owner.
    pub const fn owner(&self) -> InterfaceSymbolId {
        self.owner
    }

    /// Returns the exported ordinary name.
    pub const fn name(&self) -> &SymbolName {
        &self.name
    }

    /// Returns the accessibility required by this lookup path.
    pub const fn visibility(&self) -> MemberVisibility {
        self.visibility
    }

    /// Returns the defining interface of the target and its position there.
    pub const fn target(&self) -> ImportedSemanticAddress {
        self.target
    }
}

/// One validated interface identity surface used to create semantic symbols.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ImportedSymbolSkeletonInput {
    interface: ImportedInterfaceId,
    symbols: ImportedPackageIdentitySurface,
    relationships: Arc<[SymbolRelationship]>,
    lookups: Arc<[ImportedLookupEdge]>,
}

impl ImportedSymbolSkeletonInput {
    /// Creates immutable origin-neutral symbol input.
    pub fn new(
        interface: ImportedInterfaceId,
        symbols: ImportedPackageIdentitySurface,
        relationships: Arc<[SymbolRelationship]>,
        lookups: impl IntoIterator<Item = ImportedLookupEdge>,
    ) -> Self {
        Self {
            interface,
            symbols,
            relationships,
            lookups: shared_slice(lookups),
        }
    }

    /// Returns the loaded interface containing these symbols.
    pub const fn interface(&self) -> ImportedInterfaceId {
        self.interface
    }

    /// Returns the validated symbol identity surface.
    pub const fn symbols(&self) -> &ImportedPackageIdentitySurface {
        &self.symbols
    }

    /// Returns typed relationships supplied by the interface.
    pub fn relationships(&self) -> &[SymbolRelationship] {
        &self.relationships
    }

    /// Returns exported ordinary-name edges.
    pub fn lookups(&self) -> &[ImportedLookupEdge] {
        &self.lookups
    }
}

#[cfg(test)]
mod tests {
    use crate::{
        ImportedInterfaceId, ImportedLookupEdge, ImportedSemanticAddress, ImportedSymbolSkeletonInput,
        InterfaceSymbolId, SymbolRelationship, SymbolRelationshipKind,
    };

    use super::super::test_support::{interface_fixture, symbol_name};

    #[test]
    fn construction_inputs_preserve_typed_relationship_and_lookup_contracts() {
        let fixture = interface_fixture(6, "example.package", "run");

        assert_eq!(fixture.input.interface(), ImportedInterfaceId::new(6));

        assert_eq!(fixture.input.symbols().package_symbol_id(), InterfaceSymbolId::new(0));

        assert_eq!(
            fixture.input.relationships(),
            [
                SymbolRelationship::new(
                    SymbolRelationshipKind::PackageModule,
                    InterfaceSymbolId::new(0),
                    InterfaceSymbolId::new(1),
                    0,
                ),
                SymbolRelationship::new(
                    SymbolRelationshipKind::ModuleMember,
                    InterfaceSymbolId::new(1),
                    InterfaceSymbolId::new(2),
                    0,
                ),
            ]
        );

        assert_eq!(
            fixture.input.lookups(),
            [ImportedLookupEdge::new(
                InterfaceSymbolId::new(1),
                symbol_name("run"),
                ImportedSemanticAddress::new(ImportedInterfaceId::new(6), InterfaceSymbolId::new(2)),
                crate::MemberVisibility::Public,
            )]
        );
    }

    #[test]
    fn construction_inputs_are_send_and_sync() {
        fn assert_send_sync<T: Send + Sync>() {}

        assert_send_sync::<ImportedSymbolSkeletonInput>();
        assert_send_sync::<SymbolRelationship>();
        assert_send_sync::<ImportedLookupEdge>();
    }
}
