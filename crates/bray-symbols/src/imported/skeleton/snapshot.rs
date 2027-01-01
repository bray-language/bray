use std::collections::BTreeMap;

use crate::provider::{containing_symbol_from_provider, symbol_key_from_provider};
use crate::record::for_each_declaration_symbol;
use crate::relationship::RelationshipIndex;
use crate::{
    AnySymbolId, CallableParameterDefaultProviderSymbol, CallableParameterDefaultProviderSymbolId, ExactSymbolId,
    ExternalSymbolKey, ImportedSemanticAddress, MemberEntry, MemberLookupIndex, MemberLookupResult, MemberVisibility,
    ModuleSymbol, ModuleSymbolId, PackageSymbol, PackageSymbolId, ReceiverParameterSymbol, ReceiverParameterSymbolId,
    StructFieldDefaultProviderSymbol, StructFieldDefaultProviderSymbolId, SymbolName, SymbolProvider,
    UnionPayloadDefaultProviderSymbol, UnionPayloadDefaultProviderSymbolId,
};

use super::memos::ImportedMemos;
use super::records::ImportedRecord;
use super::surfaces::ImportedSurfaces;

pub(super) type ImportedReExports = BTreeMap<AnySymbolId, BTreeMap<SymbolName, (AnySymbolId, MemberVisibility)>>;

macro_rules! define_imported_symbol_skeleton {
    ($($record:ident, $id:ident, $variant:ident, $singular:ident, $plural:ident, $relationships:ty;)+) => {
        /// An immutable deterministic provider for symbols reconstructed from package interfaces.
        #[derive(Clone, Debug, Eq, PartialEq)]
        pub struct ImportedSymbolSkeleton {
            pub(super) surfaces: ImportedSurfaces,
            pub(super) relationships: RelationshipIndex,
            pub(super) re_exports: ImportedReExports,
            pub(super) memos: ImportedMemos,
        }

        impl ImportedSymbolSkeleton {
            /// Constructs one canonical skeleton from loaded interface surfaces.
            pub fn try_new(
                inputs: impl IntoIterator<Item = super::ImportedSymbolSkeletonInput>,
            ) -> Result<Self, super::ImportedSymbolSkeletonBuildError> {
                super::build::build_imported_symbol_skeleton(inputs)
            }

            /// Returns the IDs of all imported symbols of one category, by package and then by external key.
            pub fn ids<I: ExactSymbolId>(&self) -> impl Iterator<Item = I> {
                self.surfaces.symbols().filter_map(I::try_from_any)
            }

            /// Returns the records of all imported symbols of one category, by package and then by external key.
            pub fn records<I>(&self) -> impl Iterator<Item = &I::Record>
            where
                I: crate::SymbolRecordId<Record: 'static>,
                Self: SymbolProvider<I>,
            {
                self.ids().filter_map(|id: I| self.symbol(id))
            }

            /// Returns the records of all imported packages in the order of their identities.
            pub fn packages(&self) -> impl Iterator<Item = &PackageSymbol> {
                self.surfaces
                    .packages()
                    .filter_map(|package| self.package(PackageSymbolId::try_from_any(package)?))
            }

            /// Returns the records of all imported modules by package and then by path.
            pub fn modules(&self) -> impl Iterator<Item = &ModuleSymbol> {
                self.packages()
                    .flat_map(PackageSymbol::modules)
                    .filter_map(|module| self.module(*module))
            }

            fn record(&self, symbol: impl Into<AnySymbolId>) -> Option<&ImportedRecord> {
                self.memos
                    .record(symbol.into().symbol_id(), &self.surfaces, &self.relationships)
            }

            fn names(&self, owner: AnySymbolId) -> Option<&MemberLookupIndex<AnySymbolId>> {
                self.memos.names(owner, &self.surfaces, &self.relationships)
            }

            /// Returns an imported package through checked exact-ID access.
            pub fn package(&self, id: PackageSymbolId) -> Option<&PackageSymbol> {
                match self.record(id)? {
                    ImportedRecord::Package(record) => Some(record),
                    _ => None,
                }
            }

            /// Returns the imported package with one exact package identity.
            pub fn package_by_identity(
                &self,
                identity: &crate::PackageIdentity,
            ) -> Option<&PackageSymbol> {
                self.package(PackageSymbolId::try_from_any(self.surfaces.package(identity)?)?)
            }

            /// Returns an imported module through checked exact-ID access.
            pub fn module(&self, id: ModuleSymbolId) -> Option<&ModuleSymbol> {
                match self.record(id)? {
                    ImportedRecord::Module(record) => Some(record),
                    _ => None,
                }
            }

            /// Returns one imported module by package-relative logical path.
            pub fn module_by_path(
                &self,
                package: PackageSymbolId,
                path: &crate::ModulePathKey,
            ) -> Option<&ModuleSymbol> {
                let package = self.surfaces.find(package.symbol_id())?.1;

                // A key shares the key of its owner and its path.
                let key = ExternalSymbolKey::module(package.key().clone(), path.clone())?;

                self.module(ModuleSymbolId::try_from_any(self.symbol_by_external_key(&key)?)?)
            }

            /// Resolves one exact stable external identity.
            pub fn symbol_by_external_key(
                &self,
                key: &ExternalSymbolKey,
            ) -> Option<AnySymbolId> {
                self.surfaces.symbol_by_external_key(key)
            }

            /// Returns the symbol at one position of a loaded interface.
            pub fn symbol_by_address(&self, address: ImportedSemanticAddress) -> Option<AnySymbolId> {
                self.surfaces.symbol(address)
            }

            /// Returns one imported symbol's stable compilation semantic key.
            pub fn symbol_key(&self, symbol: AnySymbolId) -> Option<&crate::SymbolKey> {
                symbol_key_from_provider(self, symbol)
            }

            /// Returns an imported symbol's immediate semantic owner.
            pub fn containing_symbol(&self, symbol: AnySymbolId) -> Option<AnySymbolId> {
                containing_symbol_from_provider(self, symbol)
            }

            /// Returns whether recovery contributed to an imported symbol's public surface.
            ///
            /// Validated compiled interfaces cannot contain recovered public symbols.
            pub fn symbol_is_recovered(&self, symbol: AnySymbolId) -> Option<bool> {
                self.symbol_key(symbol).map(|_| false)
            }

            /// Returns the compiled-interface address backing one imported declaration symbol.
            pub fn imported_semantic_address(
                &self,
                symbol: AnySymbolId,
            ) -> Option<crate::ImportedSemanticAddress> {
                let (surface, identity) = self.surfaces.find(symbol.symbol_id())?;

                Some(ImportedSemanticAddress::new(surface.interface(), identity.id()))
            }

            /// Resolves an exported ordinary name from an imported package or module.
            pub fn lookup(&self, owner: AnySymbolId, name: &str) -> MemberLookupResult<AnySymbolId> {
                self.lookup_with_access(owner, name, |_, _| true)
            }

            /// Returns the declarations that an imported module re-exports, in name order, with the visibility of each name.
            pub fn re_exports(
                &self,
                module: ModuleSymbolId,
            ) -> impl Iterator<Item = (AnySymbolId, MemberVisibility)> {
                self.re_exports.get(&module.into()).into_iter().flat_map(BTreeMap::values).copied()
            }

            /// Resolves an imported name through the caller's accessibility policy.
            pub fn lookup_with_access(
                &self,
                owner: AnySymbolId,
                name: &str,
                mut is_accessible: impl FnMut(AnySymbolId, MemberVisibility) -> bool,
            ) -> MemberLookupResult<AnySymbolId> {
                if let Some((target, visibility)) = self.re_exports.get(&owner)
                    .and_then(|index| index.get(name))
                {
                    return if is_accessible(*target, *visibility) {
                        MemberLookupResult::Found(*target)
                    } else {
                        MemberLookupResult::Inaccessible(Box::new([*target]))
                    };
                }

                self.lookup_member_with_access(owner, name, is_accessible)
            }

            /// Resolves one ordinary member contained by an imported declaration.
            pub fn lookup_member(
                &self,
                owner: AnySymbolId,
                name: &str,
            ) -> MemberLookupResult<AnySymbolId> {
                self.lookup_member_with_access(owner, name, |_, _| true)
            }

            /// Resolves a contained member through the caller's accessibility policy.
            pub fn lookup_member_with_access(
                &self,
                owner: AnySymbolId,
                name: &str,
                is_accessible: impl FnMut(AnySymbolId, MemberVisibility) -> bool,
            ) -> MemberLookupResult<AnySymbolId> {
                self.names(owner)
                    .map_or(MemberLookupResult::NotFound, |index| index.lookup_with_access(name, is_accessible))
            }

            /// Returns declaration-level visibility when the symbol has one.
            pub fn symbol_visibility(&self, symbol: AnySymbolId) -> Option<MemberVisibility> {
                crate::provider::symbol_visibility_from_provider(self, symbol)
            }

            /// Returns the ordinary members of one imported owner in enumeration order.
            pub fn members(&self, owner: AnySymbolId) -> &[MemberEntry<AnySymbolId>] {
                self.names(owner).map_or(&[], MemberLookupIndex::members)
            }

            /// Returns one imported member's ordinary name.
            pub fn member_name(&self, member: AnySymbolId) -> Option<&SymbolName> {
                self.surfaces.find(member.symbol_id())?.1.name()
            }

            /// Returns an imported receiver parameter through checked exact-ID access.
            pub fn receiver_parameter(
                &self,
                id: ReceiverParameterSymbolId,
            ) -> Option<&ReceiverParameterSymbol> {
                match self.record(id)? {
                    ImportedRecord::ReceiverParameter(record) => Some(record),
                    _ => None,
                }
            }

            /// Returns an imported callable-default provider through checked exact-ID access.
            pub fn callable_parameter_default_provider(
                &self,
                id: CallableParameterDefaultProviderSymbolId,
            ) -> Option<&CallableParameterDefaultProviderSymbol> {
                match self.record(id)? {
                    ImportedRecord::CallableParameterDefaultProvider(record) => Some(record),
                    _ => None,
                }
            }

            /// Returns an imported struct-field provider through checked exact-ID access.
            pub fn struct_field_default_provider(
                &self,
                id: StructFieldDefaultProviderSymbolId,
            ) -> Option<&StructFieldDefaultProviderSymbol> {
                match self.record(id)? {
                    ImportedRecord::StructFieldDefaultProvider(record) => Some(record),
                    _ => None,
                }
            }

            /// Returns an imported union-payload provider through checked exact-ID access.
            pub fn union_payload_default_provider(
                &self,
                id: UnionPayloadDefaultProviderSymbolId,
            ) -> Option<&UnionPayloadDefaultProviderSymbol> {
                match self.record(id)? {
                    ImportedRecord::UnionPayloadDefaultProvider(record) => Some(record),
                    _ => None,
                }
            }

            /// Returns the imported declaration evaluated by one runtime-default provider.
            pub fn runtime_default_subject(&self, provider: AnySymbolId) -> Option<AnySymbolId> {
                match provider {
                    AnySymbolId::CallableParameterDefaultProvider(id) => self
                        .callable_parameter_default_provider(id)
                        .map(|provider| provider.subject().into()),
                    AnySymbolId::StructFieldDefaultProvider(id) => self
                        .struct_field_default_provider(id)
                        .map(|provider| provider.subject().into()),
                    AnySymbolId::UnionPayloadDefaultProvider(id) => self
                        .union_payload_default_provider(id)
                        .map(|provider| provider.subject().into()),
                    _ => None,
                }
            }

            $(
                #[doc = concat!("Returns an imported `", stringify!($variant), "` through checked exact-ID access.")]
                pub fn $singular(&self, id: crate::$id) -> Option<&crate::$record> {
                    match self.record(id)? {
                        ImportedRecord::$variant(record) => Some(record),
                        _ => None,
                    }
                }
            )+
        }

        $(
            impl SymbolProvider<crate::$id> for ImportedSymbolSkeleton {
                fn symbol(&self, id: crate::$id) -> Option<&crate::$record> {
                    self.$singular(id)
                }
            }
        )+
    };
}

for_each_declaration_symbol!(define_imported_symbol_skeleton);

macro_rules! impl_provider {
    ($id:ty, $record:ty, $access:ident) => {
        impl SymbolProvider<$id> for ImportedSymbolSkeleton {
            fn symbol(&self, id: $id) -> Option<&$record> {
                self.$access(id)
            }
        }
    };
}

impl_provider!(PackageSymbolId, PackageSymbol, package);
impl_provider!(ModuleSymbolId, ModuleSymbol, module);
impl_provider!(ReceiverParameterSymbolId, ReceiverParameterSymbol, receiver_parameter);
impl_provider!(
    CallableParameterDefaultProviderSymbolId,
    CallableParameterDefaultProviderSymbol,
    callable_parameter_default_provider
);
impl_provider!(
    StructFieldDefaultProviderSymbolId,
    StructFieldDefaultProviderSymbol,
    struct_field_default_provider
);
impl_provider!(
    UnionPayloadDefaultProviderSymbolId,
    UnionPayloadDefaultProviderSymbol,
    union_payload_default_provider
);

#[cfg(test)]
mod tests {
    use crate::{
        AnySymbolId, FunctionSymbol, FunctionSymbolId, ImportedInterfaceId, ImportedSymbolSkeleton, MemberEntry,
        MemberLookupResult, SymbolId, SymbolName, SymbolOrigin, SymbolProvider,
    };

    use super::super::test_support::{build_skeleton, interface_fixture, package_identity};

    #[test]
    fn containment_lookup_and_origin_neutral_provider_access_are_exact() {
        let fixture = interface_fixture(3, "example.package", "run");

        let skeleton = build_skeleton([fixture.input]);

        let Some(AnySymbolId::Package(package_id)) = skeleton.symbol_by_external_key(&fixture.package_key) else {
            panic!("package key must remap to a package symbol");
        };

        let Some(AnySymbolId::Module(module_id)) = skeleton.symbol_by_external_key(&fixture.module_key) else {
            panic!("module key must remap to a module symbol");
        };

        let Some(AnySymbolId::Function(function_id)) = skeleton.symbol_by_external_key(&fixture.function_key) else {
            panic!("function key must remap to a function symbol");
        };

        let Some(package) = skeleton.package(package_id) else {
            panic!("remapped package ID must resolve");
        };

        let Some(module) = skeleton.module(module_id) else {
            panic!("remapped module ID must resolve");
        };

        let Some(function) = provided_function(&skeleton, function_id) else {
            panic!("ordinary function provider contract must resolve imported records");
        };

        assert_eq!(package.modules(), [module_id]);
        assert_eq!(module.owner(), package_id.into());
        assert_eq!(module.functions(), [function_id]);
        assert_eq!(function.containing_symbol(), module_id.into());
        assert_eq!(function.origin(), SymbolOrigin::Imported);
        assert_eq!(function.declaration(), None);

        assert_eq!(skeleton.symbol_key(function_id.into()), Some(function.key()));

        assert_eq!(
            function.imported_semantic_key().map(|key| key.interface()),
            Some(ImportedInterfaceId::new(3))
        );

        assert_eq!(
            skeleton.lookup(module_id.into(), "run"),
            MemberLookupResult::Found(function_id.into())
        );

        assert_eq!(skeleton.lookup(package_id.into(), "run"), MemberLookupResult::NotFound);
    }

    #[test]
    fn records_and_names_are_made_on_demand_without_changing_the_skeleton() {
        let first = interface_fixture(3, "a.package", "first");
        let second = interface_fixture(4, "z.package", "second");

        let used = build_skeleton([first.input.clone(), second.input.clone()]);
        let untouched = build_skeleton([first.input, second.input]);

        for (module, function, name) in [
            (&first.module_key, &first.function_key, "first"),
            (&second.module_key, &second.function_key, "second"),
        ] {
            let module = used.symbol_by_external_key(module).expect("the module is imported");
            let function = used.symbol_by_external_key(function).expect("the function is imported");

            assert_eq!(used.member_name(function).map(SymbolName::as_str), Some(name));
            assert_eq!(used.members(module).iter().map(MemberEntry::id).collect::<Vec<_>>(), [function]);
            assert_eq!(used.lookup_member(module, name), MemberLookupResult::Found(function));
            assert_eq!(used.lookup_member(function, name), MemberLookupResult::NotFound);
        }

        assert_eq!(
            used.member_name(FunctionSymbolId::from_symbol_id(SymbolId::new(0)).into()),
            None
        );

        let missing = FunctionSymbolId::from_symbol_id(SymbolId::new(SymbolId::FIRST_IMPORTED.raw()));

        assert_eq!(used.function(missing), None, "the first imported symbol is a package");
        assert_eq!(used.ids::<FunctionSymbolId>().count(), 2);

        assert_eq!(
            used.records::<FunctionSymbolId>().map(FunctionSymbol::id).collect::<Vec<_>>(),
            used.ids().collect::<Vec<_>>()
        );

        assert_eq!(used, untouched);
    }

    #[test]
    fn package_identity_lookup_is_independent_of_interface_order() {
        let first = interface_fixture(3, "z.package", "first");
        let second = interface_fixture(4, "a.package", "second");

        let skeleton = build_skeleton([first.input, second.input]);
        let first_identity = package_identity("a.package");
        let second_identity = package_identity("z.package");
        let missing_identity = package_identity("missing.package");

        assert_eq!(
            skeleton
                .package_by_identity(&first_identity)
                .map(|package| package.identity().as_str()),
            Some("a.package")
        );

        assert_eq!(
            skeleton
                .package_by_identity(&second_identity)
                .map(|package| package.identity().as_str()),
            Some("z.package")
        );

        assert_eq!(skeleton.package_by_identity(&missing_identity), None);
    }

    #[test]
    fn imported_skeletons_and_records_are_send_and_sync() {
        fn assert_send_sync<T: Send + Sync>() {}

        assert_send_sync::<ImportedSymbolSkeleton>();
        assert_send_sync::<FunctionSymbol>();
    }

    fn provided_function(
        provider: &impl SymbolProvider<FunctionSymbolId>,
        id: FunctionSymbolId,
    ) -> Option<&FunctionSymbol> {
        provider.symbol(id)
    }
}
