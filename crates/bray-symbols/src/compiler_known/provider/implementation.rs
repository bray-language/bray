use std::collections::{BTreeMap, BTreeSet};

use bray_compiler_known::{
    COMPILER_KNOWN_CATALOG, CatalogScopeLocation, CompilerKnownCatalog, CompilerKnownDeclarationId,
    CompilerKnownDeclarationKey, CompilerKnownDeclarationOwner, CompilerKnownScopeId, CompilerKnownScopeKey,
};

use super::super::table::KnownSymbolTable;
use super::super::{CompilerKnownDeclarationSemantics, CompilerKnownSemanticKey, CompilerKnownSymbolRoleRegistry};
use super::declaration::{CatalogDeclaration, CatalogSymbols};
use super::lookup::{add_member_entry, build_member_indexes};
use super::signature::{CompilerKnownSignatureSymbols, allocate_signature_symbols};
use crate::allocator::CompilerKnownSymbolIds;
use crate::collection::{RecordPositions, SymbolPositions};
use crate::record::{
    CompilerKnownEnvironmentSymbol, DeclarationSymbolIdentity, ModuleSymbol, ModuleSymbolInput,
    ReceiverParameterSymbol, for_each_declaration_symbol,
};
use crate::relationship::{ModuleRelationships, RelationshipIndex};
use crate::{
    AnySymbolId, CompilerKnownEnvironmentSymbolId, ConstantSymbolId, ExactSymbolId, ImplementationSymbolId,
    MemberEntry, MemberLookupIndex, MemberValidity, MemberVisibility, ModuleOwnerId, ModulePathKey, ModuleSymbolId,
    NamedTypeSymbolId, ReceiverParameterSymbolId, SymbolId, SymbolKey, SymbolName, SymbolOrigin, SymbolProvider,
    SymbolRootKey, TraitSymbolId,
};

const HEAP_STORAGE_POLICY_KEY: &str = "Heap";

/// The symbol identity materialized for one compiler-known scope descriptor.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum CompilerKnownScopeSymbolId {
    /// The ambient scope is the compiler-known environment root itself.
    Environment(CompilerKnownEnvironmentSymbolId),
    /// A path scope is an ordinary compiler-known module.
    Module(ModuleSymbolId),
}

impl CompilerKnownScopeSymbolId {
    pub(in crate::compiler_known) fn into_any(self) -> AnySymbolId {
        match self {
            Self::Environment(id) => id.into(),
            Self::Module(id) => id.into(),
        }
    }
}

macro_rules! define_compiler_known_records {
    ($($record:ident, $id:ident, $variant:ident, $singular:ident, $plural:ident, $relationships:ty;)+) => {
        #[derive(Clone, Debug, Eq, Hash, PartialEq)]
        enum CompilerKnownRecord {
            $($variant(crate::$record),)+
        }

        impl CompilerKnownRecord {
            fn new(
                id: AnySymbolId,
                identity: DeclarationSymbolIdentity,
                relationships: &RelationshipIndex,
            ) -> Option<Self> {
                match id {
                    $(
                        AnySymbolId::$variant(id) => {
                            crate::$record::new(id, identity, relationships).map(Self::$variant)
                        }
                    )+
                    _ => None,
                }
            }

            fn id(&self) -> AnySymbolId {
                match self {
                    $(Self::$variant(record) => record.id().into(),)+
                }
            }

            fn key(&self) -> &SymbolKey {
                match self {
                    $(Self::$variant(record) => record.key(),)+
                }
            }
        }

        $(
            impl CompilerKnownSymbolProvider {
                pub(crate) fn $plural(&self) -> Vec<crate::$record> {
                    self.records
                        .values()
                        .filter_map(|record| match record {
                            CompilerKnownRecord::$variant(record) => Some(record.clone()),
                            _ => None,
                        })
                        .collect()
                }
            }

            impl SymbolProvider<crate::$id> for CompilerKnownSymbolProvider {
                fn symbol(&self, id: crate::$id) -> Option<&crate::$record> {
                    match self.records.get(id.into())? {
                        CompilerKnownRecord::$variant(record) => Some(record),
                        _ => None,
                    }
                }
            }
        )+
    };
}

for_each_declaration_symbol!(define_compiler_known_records);

/// Immutable provider for generated compiler-known symbols and semantics.
///
/// Its identities come from canonical catalog tables, so one instance can be shared across
/// compilation snapshots in the same process.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct CompilerKnownSymbolProvider {
    environment: CompilerKnownEnvironmentSymbol,
    positions: RecordPositions,
    modules: Box<[ModuleSymbol]>,
    scope_symbols: BTreeMap<CompilerKnownScopeKey, CompilerKnownScopeSymbolId>,
    declarations: CatalogSymbols,
    symbol_keys: BTreeMap<SymbolKey, AnySymbolId>,
    target_properties: BTreeMap<bray_target::TargetPropertyKind, ConstantSymbolId>,
    symbol_target_properties: BTreeMap<ConstantSymbolId, bray_target::TargetPropertyKind>,
    implemented_traits: BTreeMap<ImplementationSymbolId, TraitSymbolId>,
    role_registry: CompilerKnownSymbolRoleRegistry,
    pub(super) member_indexes: KnownSymbolTable<MemberLookupIndex<AnySymbolId>>,
    pub(super) internal_types: BTreeMap<SymbolName, NamedTypeSymbolId>,
    completion_children: KnownSymbolTable<Box<[AnySymbolId]>>,
    receivers: Box<[ReceiverParameterSymbol]>,
    records: KnownSymbolTable<CompilerKnownRecord>,
    /// The first ID behind the compiler-known symbols.
    symbol_end: SymbolId,
}

struct BuiltDeclarations {
    records: KnownSymbolTable<CompilerKnownRecord>,
    relationships: RelationshipIndex,
    member_indexes: KnownSymbolTable<MemberLookupIndex<AnySymbolId>>,
}

impl CompilerKnownSymbolProvider {
    /// Constructs a shareable provider from checked-in generated catalog tables.
    pub fn build() -> Self {
        let catalog = &COMPILER_KNOWN_CATALOG;
        let mut ids = CompilerKnownSymbolIds::new();
        let environment_id = CompilerKnownEnvironmentSymbolId::from_symbol_id(ids.next());

        let CatalogScopes { scopes, modules, module_members } = build_scopes(catalog, environment_id, &mut ids);

        let declarations = CatalogSymbols::allocate(catalog, &mut ids);
        let catalog_declarations = declarations.declarations();

        let CompilerKnownSignatureSymbols { declarations: parameters, receivers, children } =
            allocate_signature_symbols(&catalog_declarations, &mut ids);

        // The children of a declaration start with the parameters of its signature.
        let mut relationships = RelationshipIndex::new(SymbolPositions::Following(SymbolId::FIRST));

        for (child, owner) in children {
            relationships.add_symbol(child, owner);
        }

        let BuiltDeclarations { records, relationships, member_indexes } = build_declarations(
            &catalog_declarations,
            &scopes,
            &declarations,
            parameters,
            relationships,
            module_members,
        );

        let super::target::TargetPropertySymbols {
            properties: target_properties,
            symbols: symbol_target_properties,
        } = super::target::build_target_properties(&declarations);

        let role_registry = CompilerKnownSymbolRoleRegistry::build(&declarations);

        let modules = modules
            .into_iter()
            .map(|module| {
                let module_relationships = ModuleRelationships::new(module.id().into(), &relationships);

                module.with_relationships(module_relationships)
            })
            .collect();

        let mut positions = RecordPositions::new(SymbolPositions::Following(SymbolId::FIRST));
        let modules = positions.add(modules, ModuleSymbol::id);
        let module_ids = modules.iter().map(ModuleSymbol::id).collect::<Box<[_]>>();

        // Modules come before the declarations of the environment.
        let environment_children = module_ids
            .iter()
            .copied()
            .map(Into::into)
            .chain(relationships.children(environment_id.into()).iter().copied())
            .collect();

        let environment = CompilerKnownEnvironmentSymbol::new(
            environment_id,
            SymbolKey::compiler_known_environment(),
            module_ids,
            ModuleRelationships::new(environment_id.into(), &relationships),
        );

        let completion_children = relationships
            .into_completion_children()
            .into_iter()
            .chain([(environment_id.into(), environment_children)])
            .collect();

        // The map and the records share the text of each key.
        let symbol_keys = records
            .values()
            .map(|record| (record.key().clone(), record.id()))
            .chain(receivers.iter().map(|receiver| (receiver.key().clone(), receiver.id().into())))
            .collect();

        let receivers = positions.add(receivers, ReceiverParameterSymbol::id);

        Self {
            environment,
            positions,
            modules,
            scope_symbols: catalog
                .compiler_known_scopes()
                .iter()
                // A scope key shares its catalog text.
                .map(|scope| (scope.key().clone(), scopes[&scope.id()]))
                .collect(),
            internal_types: super::lookup::internal_types(&catalog_declarations),
            implemented_traits: super::lookup::implemented_traits(&catalog_declarations),
            declarations,
            symbol_keys,
            target_properties,
            symbol_target_properties,
            role_registry,
            member_indexes,
            completion_children,
            receivers,
            records,
            symbol_end: ids.end(),
        }
    }

    /// Returns the dedicated compiler-known environment root.
    pub const fn environment(&self) -> &CompilerKnownEnvironmentSymbol {
        &self.environment
    }

    /// Returns compiler-known module records in canonical scope order.
    pub fn modules(&self) -> &[ModuleSymbol] {
        &self.modules
    }

    /// Returns the symbol represented by a stable compiler-known scope key.
    pub fn scope_symbol(&self, key: &CompilerKnownScopeKey) -> Option<CompilerKnownScopeSymbolId> {
        self.scope_symbols.get(key).copied()
    }

    /// Returns the complete stable scope-key map for compilation infrastructure.
    pub const fn scope_symbols(&self) -> &BTreeMap<CompilerKnownScopeKey, CompilerKnownScopeSymbolId> {
        &self.scope_symbols
    }

    /// Returns the exact ordinary symbol identity represented by a stable declaration key.
    pub fn declaration_symbol<I: ExactSymbolId>(&self, key: &CompilerKnownDeclarationKey) -> Option<I> {
        I::try_from_any(self.untyped_declaration_symbol(key)?)
    }

    /// Returns the compiler-known default heap storage-policy type.
    pub fn heap_storage_policy(&self) -> Option<crate::StructSymbolId> {
        let key = CompilerKnownDeclarationKey::try_new(HEAP_STORAGE_POLICY_KEY)?;

        self.declaration_symbol(&key)
    }

    /// Returns the compiler-known constant exposing one language target property.
    pub fn target_property_symbol(&self, property: bray_target::TargetPropertyKind) -> Option<ConstantSymbolId> {
        self.target_properties.get(&property).copied()
    }

    /// Returns the language target property exposed by a compiler-known constant.
    pub fn symbol_target_property(&self, symbol: ConstantSymbolId) -> Option<bray_target::TargetPropertyKind> {
        self.symbol_target_properties.get(&symbol).copied()
    }

    /// Returns the symbol of a declaration, whatever its kind is.
    pub fn untyped_declaration_symbol(&self, key: &CompilerKnownDeclarationKey) -> Option<AnySymbolId> {
        self.declarations.symbol_by_key(key)
    }

    /// Returns the stable key of a declaration.
    pub fn declaration_key(&self, symbol: AnySymbolId) -> Option<&'static CompilerKnownDeclarationKey> {
        let declaration = self.declaration_id(symbol)?;

        self.catalog()
            .compiler_known_declaration(declaration)
            .map(|descriptor| descriptor.key())
    }

    /// Returns the trait that a compiler-known implementation implements. An inherent implementation has none.
    pub fn implemented_trait(&self, implementation: ImplementationSymbolId) -> Option<TraitSymbolId> {
        self.implemented_traits.get(&implementation).copied()
    }

    /// Returns the symbols of all declarations in the order of their stable keys.
    pub fn declaration_symbols(&self) -> &[AnySymbolId] {
        self.declarations.symbols()
    }

    /// Returns every declaration-surface symbol by its stable compiler-known key.
    pub const fn symbol_keys(&self) -> &BTreeMap<SymbolKey, AnySymbolId> {
        &self.symbol_keys
    }

    /// Returns stable typed routes for compiler-known semantic roles.
    pub const fn role_registry(&self) -> &CompilerKnownSymbolRoleRegistry {
        &self.role_registry
    }

    /// Creates a typed semantic key when a declaration has the requested ordinary symbol kind.
    pub fn semantic_key<I: ExactSymbolId>(
        &self,
        key: &CompilerKnownDeclarationKey,
    ) -> Option<CompilerKnownSemanticKey<I>> {
        let symbol = self.declaration_symbol::<I>(key)?;
        let declaration = self.declaration_id(symbol.into())?;

        Some(CompilerKnownSemanticKey::new(declaration))
    }

    /// Resolves immutable descriptor-backed semantics for one validated typed request.
    pub fn declaration_semantics<I: ExactSymbolId>(
        &self,
        key: CompilerKnownSemanticKey<I>,
    ) -> Option<CompilerKnownDeclarationSemantics<'static>> {
        if self.declarations.symbol(key.declaration()).kind() != I::KIND {
            return None;
        }

        Some(self.semantics(key.declaration()))
    }

    /// Resolves descriptor-backed semantics for one independently cataloged symbol.
    pub fn declaration_semantics_for_symbol(
        &self,
        symbol: AnySymbolId,
    ) -> Option<CompilerKnownDeclarationSemantics<'static>> {
        self.declaration_id(symbol).map(|declaration| self.semantics(declaration))
    }

    fn semantics(&self, declaration: CompilerKnownDeclarationId) -> CompilerKnownDeclarationSemantics<'static> {
        let (descriptor, surface) = self.declarations.descriptor(declaration);

        CompilerKnownDeclarationSemantics::new(descriptor, surface)
    }

    /// Returns the first ID behind the compiler-known symbols.
    pub(crate) const fn symbol_end(&self) -> SymbolId {
        self.symbol_end
    }

    /// Returns the syntax of every built-in declaration.
    pub fn declaration_syntax() -> bray_syntax::GeneratedSyntax {
        let surfaces = COMPILER_KNOWN_CATALOG.declaration_surfaces();

        bray_syntax::GeneratedSyntax::new(
            surfaces.iter().map(|surface| (surface.source_id(), surface.node_count())),
            |source_id| {
                COMPILER_KNOWN_CATALOG
                    .declaration_surface_with_source(source_id)
                    .expect("generated syntax only asks for the surfaces that describe it")
                    .syntax_fragment()
                    .unwrap_or_else(|cause| panic!("a catalog surface has valid preparsed syntax: cause={cause:?}"))
            },
        )
    }

    pub(in crate::compiler_known) const fn catalog(&self) -> &'static CompilerKnownCatalog {
        self.declarations.catalog()
    }

    pub(crate) fn completion_children(&self, symbol: AnySymbolId) -> &[AnySymbolId] {
        self.completion_children.get(symbol).map_or(&[], Box::as_ref)
    }

    pub(crate) fn receivers(&self) -> Vec<ReceiverParameterSymbol> {
        self.receivers.to_vec()
    }

    pub(in crate::compiler_known) fn declaration_id(&self, symbol: AnySymbolId) -> Option<CompilerKnownDeclarationId> {
        self.declarations.declaration(symbol)
    }
}

impl SymbolProvider<CompilerKnownEnvironmentSymbolId> for CompilerKnownSymbolProvider {
    fn symbol(&self, id: CompilerKnownEnvironmentSymbolId) -> Option<&CompilerKnownEnvironmentSymbol> {
        (self.environment.id() == id).then_some(&self.environment)
    }
}

impl SymbolProvider<ModuleSymbolId> for CompilerKnownSymbolProvider {
    fn symbol(&self, id: ModuleSymbolId) -> Option<&ModuleSymbol> {
        self.positions.get(&self.modules, id)
    }
}

impl SymbolProvider<ReceiverParameterSymbolId> for CompilerKnownSymbolProvider {
    fn symbol(&self, id: ReceiverParameterSymbolId) -> Option<&ReceiverParameterSymbol> {
        self.positions.get(&self.receivers, id)
    }
}

struct CatalogScopes {
    scopes: BTreeMap<CompilerKnownScopeId, CompilerKnownScopeSymbolId>,
    modules: Vec<ModuleSymbol>,
    module_members: BTreeMap<AnySymbolId, Vec<MemberEntry<AnySymbolId>>>,
}

fn build_scopes(
    catalog: &CompilerKnownCatalog,
    environment: CompilerKnownEnvironmentSymbolId,
    ids: &mut CompilerKnownSymbolIds,
) -> CatalogScopes {
    // Every prefix of a module path is a module too.
    let module_paths = catalog
        .compiler_known_scopes()
        .iter()
        .filter_map(|scope| match scope.location() {
            CatalogScopeLocation::Ambient => None,
            CatalogScopeLocation::Module(path) => Some(path.segments().collect::<Vec<_>>()),
        })
        .flat_map(|segments| (1..=segments.len()).map(move |length| module_path(&segments[..length])))
        .collect::<BTreeSet<_>>();

    let mut module_ids = BTreeMap::new();
    let mut modules = Vec::with_capacity(module_paths.len());

    // The key, the index and the record of a module share its path.
    for path in module_paths {
        let id = ModuleSymbolId::from_symbol_id(ids.next());

        module_ids.insert(path.clone(), id);

        modules.push(ModuleSymbol::new(ModuleSymbolInput {
            id,
            key: SymbolKey::module(SymbolRootKey::CompilerKnownEnvironment, path.clone()),
            owner: ModuleOwnerId::from(environment),
            path,
            origin: SymbolOrigin::CompilerKnown,
            visibility: MemberVisibility::Public,
            is_trusted: false,
            declarations: Box::new([]),
            module_parts: Box::new([]),
            is_recovered: false,
        }));
    }

    let mut module_members = BTreeMap::<_, Vec<_>>::new();

    for module in &modules {
        let segments = module.path().segments().collect::<Vec<_>>();

        let (name, parent) = segments.split_last().expect("a module path is never empty");

        let owner = if parent.is_empty() {
            AnySymbolId::from(environment)
        } else {
            module_ids[&module_path(parent)].into()
        };

        module_members.entry(owner).or_default().push(MemberEntry::new(
            module.id().into(),
            SymbolName::try_new(*name).expect("a segment of a catalog path is a name"),
            MemberVisibility::Public,
            MemberValidity::Valid,
        ));
    }

    let scopes = catalog
        .compiler_known_scopes()
        .iter()
        .map(|scope| {
            let symbol = match scope.location() {
                CatalogScopeLocation::Ambient => CompilerKnownScopeSymbolId::Environment(environment),
                CatalogScopeLocation::Module(path) => {
                    CompilerKnownScopeSymbolId::Module(module_ids[&module_path(&path.segments().collect::<Vec<_>>())])
                }
            };

            (scope.id(), symbol)
        })
        .collect();

    CatalogScopes { scopes, modules, module_members }
}

fn module_path(segments: &[&str]) -> ModulePathKey {
    ModulePathKey::try_new(segments.iter().copied())
        .unwrap_or_else(|error| panic!("a catalog path is a module path: {segments:?}: {error:?}"))
}

fn build_declarations(
    catalog_declarations: &[CatalogDeclaration],
    scopes: &BTreeMap<CompilerKnownScopeId, CompilerKnownScopeSymbolId>,
    symbols: &CatalogSymbols,
    parameters: Vec<(AnySymbolId, DeclarationSymbolIdentity)>,
    mut relationships: RelationshipIndex,
    mut member_entries: BTreeMap<AnySymbolId, Vec<MemberEntry<AnySymbolId>>>,
) -> BuiltDeclarations {
    let mut identities = Vec::with_capacity(catalog_declarations.len() + parameters.len());

    for declaration in catalog_declarations {
        let CatalogDeclaration { descriptor, symbol, key } = declaration;
        let signature = descriptor.signature();

        let owner = match descriptor.owner() {
            CompilerKnownDeclarationOwner::Scope(scope) => scopes[&scope].into_any(),
            CompilerKnownDeclarationOwner::Declaration(owner) => symbols.symbol(owner),
        };

        relationships.add_symbol(*symbol, owner);

        if signature.is_mutable() {
            relationships.allow_mutation(*symbol);
        }

        if signature.is_positional() {
            relationships.allow_positional(*symbol);
        }

        add_member_entry(&mut member_entries, declaration, owner);

        identities.push((
            *symbol,
            DeclarationSymbolIdentity::compiler_known(
                // The record shares the text of the key with the keys of its parameters.
                key.clone(),
                owner,
                descriptor.id(),
                descriptor.surface(),
                declaration.origin(),
            ),
        ));
    }

    for (symbol, identity) in &parameters {
        // As in source, a generic parameter is a name in the scope of the declaration it belongs to.
        if matches!(
            symbol,
            AnySymbolId::GenericTypeParameter(_) | AnySymbolId::GenericConstParameter(_)
        ) && let Some(name) = identity.inferred_name()
        {
            member_entries
                .entry(identity.containing_symbol())
                .or_default()
                .push(MemberEntry::new(
                    *symbol,
                    // A name shares its text.
                    name.clone(),
                    MemberVisibility::Public,
                    MemberValidity::Valid,
                ));
        }
    }

    identities.extend(parameters);

    let records = identities
        .into_iter()
        .map(|(symbol, identity)| {
            let record = CompilerKnownRecord::new(symbol, identity, &relationships)
                .unwrap_or_else(|| panic!("a catalog declaration has a record of its kind: {symbol:?}"));

            (symbol, record)
        })
        .collect();

    BuiltDeclarations {
        records,
        relationships,
        member_indexes: build_member_indexes(member_entries),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use bray_compiler_known::COMPILER_KNOWN_CATALOG;
    use bray_target::TargetPropertyKind;

    use crate::compiler_known::test_support::{build_provider, declaration_key, scope_key, struct_id};
    use crate::{
        CallablePosition, CompilerKnownScopeSymbolId, CompilerKnownSymbolProvider, FunctionSymbolId, StructSymbolId,
        SymbolKind, SymbolOrigin, SymbolProvider, TrustedCapabilitySymbolId, UnionPayloadFieldSymbolId,
    };

    #[test]
    fn generated_catalog_builds_deterministic_typed_symbols() {
        let first = build_provider();
        let second = build_provider();

        assert_eq!(first, second);
        assert_eq!(first.environment().id().symbol_id().raw(), 0);

        let bool_key = declaration_key("Bool");

        let Some(bool_id) = first.declaration_symbol::<StructSymbolId>(&bool_key) else {
            panic!("Bool must have a compiler-known symbol");
        };

        assert_eq!(bool_id.kind(), SymbolKind::Struct);
    }

    #[test]
    fn declaration_syntax_numbers_all_nodes_without_gaps() {
        let syntax = CompilerKnownSymbolProvider::declaration_syntax();
        let mut ordinals = Vec::new();

        for fragment in syntax.fragments() {
            bray_syntax::walk_syntax_node(&fragment.root(), |event| {
                if let bray_syntax::SyntaxWalkEvent::EnterNode(node) = event {
                    ordinals.extend(syntax.node_ordinal(
                        node.source().source_id(),
                        node.kind(),
                        node.source().layout().stable_full_range(node.full_range()),
                        node.is_recovered(),
                    ));
                }

                bray_syntax::SyntaxWalkControl::Continue
            });
        }

        assert!(ordinals.iter().copied().eq(0..ordinals.len()));
    }

    #[test]
    fn stable_scope_and_declaration_keys_recover_only_exact_categories() {
        let provider = build_provider();
        let ambient = scope_key("Ambient");

        assert_eq!(
            provider.scope_symbol(&ambient),
            Some(CompilerKnownScopeSymbolId::Environment(provider.environment().id()))
        );

        assert_eq!(provider.scope_symbol(&scope_key("Missing")), None);

        assert_eq!(
            provider.scope_symbols().len(),
            COMPILER_KNOWN_CATALOG.compiler_known_scopes().len()
        );

        let bool_key = declaration_key("Bool");

        assert!(provider.semantic_key::<StructSymbolId>(&bool_key).is_some());
        assert_eq!(provider.semantic_key::<FunctionSymbolId>(&bool_key), None);

        assert_eq!(provider.declaration_symbol::<StructSymbolId>(&declaration_key("Missing")), None);

        let raw_memory = declaration_key("RawMemoryCapability");

        assert!(provider.declaration_symbol::<TrustedCapabilitySymbolId>(&raw_memory).is_some());

        assert_eq!(provider.declaration_symbol::<crate::PredicateSymbolId>(&raw_memory), None);

        assert_eq!(
            provider.declaration_symbols().len(),
            COMPILER_KNOWN_CATALOG.compiler_known_declarations().len()
        );
    }

    #[test]
    fn ordinary_records_retain_catalog_origin_and_typed_containment() {
        let provider = build_provider();

        let bool_key = declaration_key("Bool");
        let raw_pointer_key = declaration_key("DataPointer");
        let memory_copy_key = declaration_key("MemoryCopy");

        let bool_id = struct_id(&provider, &bool_key);
        let raw_pointer_id = struct_id(&provider, &raw_pointer_key);

        let Some(bool_symbol) = SymbolProvider::<StructSymbolId>::symbol(&provider, bool_id) else {
            panic!("Bool struct record must resolve");
        };

        let Some(raw_pointer) = SymbolProvider::<StructSymbolId>::symbol(&provider, raw_pointer_id) else {
            panic!("RawPointer struct record must resolve");
        };

        assert_eq!(bool_symbol.origin(), SymbolOrigin::CompilerKnown);
        assert_eq!(raw_pointer.fields().len(), 1);
        assert_eq!(bool_symbol.declaration(), None);

        assert!(bool_symbol.compiler_known_declaration().is_some());
        assert!(bool_symbol.compiler_known_surface().is_some());
        assert!(provider.environment().structures().contains(&bool_id));

        let module_ids = provider.modules().iter().map(|module| module.id()).collect::<Vec<_>>();

        assert_eq!(provider.environment().modules(), module_ids);

        let Some(function_id) = provider.declaration_symbol::<FunctionSymbolId>(&memory_copy_key) else {
            panic!("MemoryCopy must have a symbol");
        };

        let Some(memory_copy) = SymbolProvider::<FunctionSymbolId>::symbol(&provider, function_id) else {
            panic!("MemoryCopy function record must resolve");
        };

        assert_eq!(memory_copy.origin(), SymbolOrigin::CompilerProvided);

        let error_field_key = declaration_key("ResultVariant1ErrorError");

        let Some(error_field_id) = provider.declaration_symbol::<UnionPayloadFieldSymbolId>(&error_field_key) else {
            panic!("Result.Error payload field must have a symbol");
        };

        let Some(error_field) = SymbolProvider::<UnionPayloadFieldSymbolId>::symbol(&provider, error_field_id) else {
            panic!("Result.Error payload field record must resolve");
        };

        assert_eq!(error_field.position(), CallablePosition::PositionalOrNamed);
    }

    #[test]
    fn concurrent_provider_construction_and_semantic_reads_are_deterministic() {
        let expected = Arc::new(build_provider());

        let workers = (0..4)
            .map(|_| {
                let expected = Arc::clone(&expected);

                std::thread::spawn(move || {
                    let actual = build_provider();

                    assert_eq!(actual, *expected);

                    let key = declaration_key("Bool");

                    let Some(semantic_key) = actual.semantic_key::<StructSymbolId>(&key) else {
                        panic!("Bool semantic key must resolve concurrently");
                    };

                    let Some(semantics) = actual.declaration_semantics(semantic_key) else {
                        panic!("Bool semantics must resolve concurrently");
                    };

                    assert_eq!(semantics.descriptor().key(), &key);
                })
            })
            .collect::<Vec<_>>();

        for worker in workers {
            if let Err(error) = worker.join() {
                panic!("parallel compiler-known provider failed: {error:?}");
            }
        }
    }

    #[test]
    fn target_properties_round_trip_through_exact_constant_symbols() {
        let provider = build_provider();
        let mut symbols = std::collections::BTreeSet::new();

        for &property in TargetPropertyKind::ALL {
            let symbol = provider
                .target_property_symbol(property)
                .unwrap_or_else(|| panic!("target property must have a compiler-known symbol: {property:?}"));

            assert!(symbols.insert(symbol));
            assert_eq!(provider.symbol_target_property(symbol), Some(property));
        }

        assert_eq!(symbols.len(), TargetPropertyKind::ALL.len());
    }
}
