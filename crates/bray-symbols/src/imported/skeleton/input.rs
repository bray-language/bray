use std::sync::Arc;

use bray_base::shared_slice;

use crate::{
    ImportedInterfaceId, ImportedPackageIdentitySurface, ImportedSemanticAddress, InterfaceSymbolId, MemberVisibility,
    SymbolName,
};

/// One declaration that an overload family refers to.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct ImportedOverloadArm {
    overload: InterfaceSymbolId,
    arm: InterfaceSymbolId,
}

impl ImportedOverloadArm {
    /// Names one arm of an overload family.
    pub const fn new(overload: InterfaceSymbolId, arm: InterfaceSymbolId) -> Self {
        Self { overload, arm }
    }

    /// Returns the overload family.
    pub const fn overload(self) -> InterfaceSymbolId {
        self.overload
    }

    /// Returns the declaration that the family refers to.
    pub const fn arm(self) -> InterfaceSymbolId {
        self.arm
    }
}

/// One name that a module exports for a declaration of another module, with the interface that defines the declaration.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct ImportedReExport {
    owner: InterfaceSymbolId,
    name: SymbolName,
    target: ImportedSemanticAddress,
    visibility: MemberVisibility,
}

impl ImportedReExport {
    /// Creates one imported re-export.
    pub const fn new(
        owner: InterfaceSymbolId,
        name: SymbolName,
        target: ImportedSemanticAddress,
        visibility: MemberVisibility,
    ) -> Self {
        Self { owner, name, target, visibility }
    }

    /// Returns the module that exports the name.
    pub const fn owner(&self) -> InterfaceSymbolId {
        self.owner
    }

    /// Returns the exported name.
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
    overload_arms: Arc<[ImportedOverloadArm]>,
    re_exports: Arc<[ImportedReExport]>,
}

impl ImportedSymbolSkeletonInput {
    /// Creates immutable origin-neutral symbol input.
    ///
    /// The arms must be the validated arms of the interface surface, which keeps those of a family in their order.
    pub fn new(
        interface: ImportedInterfaceId,
        symbols: ImportedPackageIdentitySurface,
        overload_arms: Arc<[ImportedOverloadArm]>,
        re_exports: impl IntoIterator<Item = ImportedReExport>,
    ) -> Self {
        Self {
            interface,
            symbols,
            overload_arms,
            re_exports: shared_slice(re_exports),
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

    /// Returns the arms of the overload families.
    pub fn overload_arms(&self) -> &Arc<[ImportedOverloadArm]> {
        &self.overload_arms
    }

    /// Returns the names that modules export for declarations of other modules.
    pub fn re_exports(&self) -> &[ImportedReExport] {
        &self.re_exports
    }
}

#[cfg(test)]
mod tests {
    use crate::{
        ImportedInterfaceId, ImportedOverloadArm, ImportedReExport, ImportedSemanticAddress,
        ImportedSymbolSkeletonInput, InterfaceSymbolId,
    };

    use super::super::test_support::{interface_fixture_with_lookup, symbol_name};

    #[test]
    fn construction_inputs_preserve_symbols_and_re_exports() {
        let fixture = interface_fixture_with_lookup(6, "example.package", ["api"], "run", "renamed");

        assert_eq!(fixture.input.interface(), ImportedInterfaceId::new(6));

        assert_eq!(fixture.input.symbols().package_symbol_id(), InterfaceSymbolId::new(0));

        assert_eq!(
            fixture.input.re_exports(),
            [ImportedReExport::new(
                InterfaceSymbolId::new(1),
                symbol_name("renamed"),
                ImportedSemanticAddress::new(ImportedInterfaceId::new(6), InterfaceSymbolId::new(2)),
                crate::MemberVisibility::Public,
            )]
        );
    }

    #[test]
    fn construction_inputs_are_send_and_sync() {
        fn assert_send_sync<T: Send + Sync>() {}

        assert_send_sync::<ImportedSymbolSkeletonInput>();
        assert_send_sync::<ImportedOverloadArm>();
        assert_send_sync::<ImportedReExport>();
    }
}
