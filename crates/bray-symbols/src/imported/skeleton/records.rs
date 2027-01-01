use crate::record::{DeclarationSymbolIdentity, ImportedSymbolBacking, ModuleSymbolInput, for_each_declaration_symbol};
use crate::relationship::{ModuleRelationships, RelationshipIndex, callable_owner};
use crate::{
    AnySymbolId, CallableParameterDefaultProviderSymbol, ExactSymbolId, ExternalSymbolKeyData, ImportedSymbolIdentity,
    ModuleOwnerId, ModuleSymbol, PackageSymbol, ReceiverParameterSymbol, StructFieldDefaultProviderSymbol, SymbolId,
    SymbolKey, SymbolOrigin, SymbolRootKey, UnionPayloadDefaultProviderSymbol,
};

use super::surfaces::{ImportedSurface, ImportedSurfaces};

macro_rules! define_imported_record {
    ($($record:ident, $id:ident, $variant:ident, $singular:ident, $plural:ident, $relationships:ty;)+) => {
        /// The record of one imported symbol. It is made when something first asks for it.
        #[derive(Clone, Debug)]
        pub(super) enum ImportedRecord {
            Package(Box<PackageSymbol>),
            Module(Box<ModuleSymbol>),
            ReceiverParameter(Box<ReceiverParameterSymbol>),
            CallableParameterDefaultProvider(Box<CallableParameterDefaultProviderSymbol>),
            StructFieldDefaultProvider(Box<StructFieldDefaultProviderSymbol>),
            UnionPayloadDefaultProvider(Box<UnionPayloadDefaultProviderSymbol>),
            $($variant(Box<crate::$record>),)+
        }

        impl ImportedRecord {
            fn declaration(
                symbol: AnySymbolId,
                identity: DeclarationSymbolIdentity,
                relationships: &RelationshipIndex,
            ) -> Option<Self> {
                match symbol {
                    $(
                        AnySymbolId::$variant(id) => {
                            crate::$record::new(id, identity, relationships).map(|record| Self::$variant(Box::new(record)))
                        }
                    )+
                    _ => None,
                }
            }
        }
    };
}

for_each_declaration_symbol!(define_imported_record);

impl ImportedRecord {
    pub(super) fn new(symbol: SymbolId, surfaces: &ImportedSurfaces, relationships: &RelationshipIndex) -> Self {
        let (surface, identity) = surfaces
            .find(symbol)
            .expect("only symbols of the surfaces have a place for a record");

        Self::from_identity(surface, identity, relationships)
            .unwrap_or_else(|| panic!("a validated interface surface has no owner for {identity:?}"))
    }

    fn from_identity(
        surface: &ImportedSurface,
        identity: &ImportedSymbolIdentity,
        relationships: &RelationshipIndex,
    ) -> Option<Self> {
        let symbol = surface.contained(identity.id());
        let container = identity.container().map(|container| surface.contained(container));
        let key = imported_symbol_key(identity);
        let backing = ImportedSymbolBacking::new(surface.interface(), identity.id());

        let record =
            match symbol {
                AnySymbolId::Package(id) => {
                    let modules = relationships
                        .children(symbol)
                        .iter()
                        .filter_map(|member| crate::ModuleSymbolId::try_from_any(*member))
                        .collect();

                    Self::Package(Box::new(PackageSymbol::new(
                        id,
                        key,
                        // The record owns its identity, which is Arc-backed.
                        identity.key().package_identity().clone(),
                        SymbolOrigin::Imported,
                        modules,
                    )))
                }
                AnySymbolId::Module(id) => {
                    let ExternalSymbolKeyData::Module { path, .. } = identity.key().data() else {
                        return None;
                    };

                    let module = ModuleSymbol::new(ModuleSymbolInput {
                        id,
                        key,
                        owner: ModuleOwnerId::from(crate::PackageSymbolId::try_from_any(container?)?),
                        path: path.clone(),
                        origin: SymbolOrigin::Imported,
                        visibility: identity.visibility(),
                        declarations: Box::new([]),
                        module_parts: Box::new([]),
                        is_recovered: false,
                    });

                    let relationships = ModuleRelationships::new(symbol, relationships);

                    Self::Module(Box::new(module.with_relationships(relationships)))
                }
                AnySymbolId::ReceiverParameter(id) => {
                    let owner = callable_owner(container?)?;

                    Self::ReceiverParameter(Box::new(ReceiverParameterSymbol::new_imported(id, key, owner, backing)))
                }
                AnySymbolId::CallableParameterDefaultProvider(id) => {
                    let subject = crate::CallableParameterSymbolId::try_from_any(container?)?;

                    Self::CallableParameterDefaultProvider(Box::new(
                        CallableParameterDefaultProviderSymbol::new_imported(id, key, subject.into(), subject, backing),
                    ))
                }
                AnySymbolId::StructFieldDefaultProvider(id) => {
                    let subject = crate::StructFieldSymbolId::try_from_any(container?)?;

                    Self::StructFieldDefaultProvider(Box::new(StructFieldDefaultProviderSymbol::new_imported(
                        id,
                        key,
                        subject.into(),
                        subject,
                        backing,
                    )))
                }
                AnySymbolId::UnionPayloadDefaultProvider(id) => {
                    let subject = crate::UnionPayloadFieldSymbolId::try_from_any(container?)?;

                    Self::UnionPayloadDefaultProvider(Box::new(UnionPayloadDefaultProviderSymbol::new_imported(
                        id,
                        key,
                        subject.into(),
                        subject,
                        backing,
                    )))
                }
                _ => {
                    let identity = DeclarationSymbolIdentity::imported(key, container?, backing, identity.visibility());

                    return Self::declaration(symbol, identity, relationships);
                }
            };

        Some(record)
    }
}

fn imported_symbol_key(identity: &ImportedSymbolIdentity) -> SymbolKey {
    match identity.key().data() {
        ExternalSymbolKeyData::Package(package) => SymbolKey::package(package.clone()),
        ExternalSymbolKeyData::Module { package, path } => {
            SymbolKey::module(SymbolRootKey::Package(package.package_identity().clone()), path.clone())
        }
        ExternalSymbolKeyData::Declaration { .. } | ExternalSymbolKeyData::Synthesized { .. } => {
            SymbolKey::external(identity.key().clone())
        }
    }
}
