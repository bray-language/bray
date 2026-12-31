use std::collections::BTreeMap;
use std::sync::Arc;

use bray_declarations::{
    ChangedPieces, DeclarationId, ModulePartId, PieceReader, SyntaxAnchor, TablePiece, TablePieceKind,
};
use bray_syntax::SyntaxTree;

use crate::allocator::SourceSymbolIds;
use crate::collection::{RecordPositions, members_piece, symbol_piece};
use crate::provider::{containing_symbol_from_provider, symbol_key_from_provider};
use crate::record::{
    CallableParameterDefaultProviderSymbol, CompilerKnownEnvironmentSymbol, ModuleSymbol, PackageSymbol,
    ReceiverParameterSymbol, StructFieldDefaultProviderSymbol, UnionPayloadDefaultProviderSymbol,
    for_each_declaration_symbol,
};
use crate::{
    AnySymbolId, CallableParameterDefaultProviderSymbolId, CompilerKnownEnvironmentSymbolId,
    CompilerKnownSymbolProvider, MemberLookupIndex, MemberLookupResult, MemberVisibility, ModuleOwnerId, ModulePathKey,
    ModuleSymbolId, PackageIdentity, PackageSymbolId, ReceiverParameterSymbolId, StructFieldDefaultProviderSymbolId,
    SymbolGraphBuildError, SymbolId, SymbolKeyData, SymbolKind, SymbolProvider, SymbolRecordId, SymbolRootId, SymbolRootKey,
    UnionPayloadDefaultProviderSymbolId,
};

/// The deterministic roots of an immutable compilation-wide symbol graph.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct SymbolGraphRoots {
    compiler_known: CompilerKnownEnvironmentSymbolId,
    packages: Box<[PackageSymbolId]>,
}

impl SymbolGraphRoots {
    pub(crate) fn new(compiler_known: CompilerKnownEnvironmentSymbolId, packages: Box<[PackageSymbolId]>) -> Self {
        Self { compiler_known, packages }
    }

    /// Returns the single compiler-known environment root.
    pub const fn compiler_known(&self) -> CompilerKnownEnvironmentSymbolId {
        self.compiler_known
    }

    /// Returns package roots in stable identity order.
    pub fn packages(&self) -> &[PackageSymbolId] {
        &self.packages
    }

    /// Iterates over every root while preserving its exact symbol category.
    pub fn iter(&self) -> impl Iterator<Item = SymbolRootId> + '_ {
        std::iter::once(SymbolRootId::from(self.compiler_known))
            .chain(self.packages.iter().copied().map(SymbolRootId::from))
    }
}

macro_rules! map_callable_symbol {
    ($graph:expr, $callable:expr, $map:expr) => {
        match $callable {
            crate::CallableSymbolId::Function(id) => $graph.function(id).map($map),
            crate::CallableSymbolId::TypeMember(id) => $graph.type_callable_member(id).map($map),
            crate::CallableSymbolId::TraitMember(id) => $graph.trait_callable_member(id).map($map),
            crate::CallableSymbolId::TraitFulfillment(id) => $graph.trait_callable_fulfillment(id).map($map),
            crate::CallableSymbolId::Constructor(id) => $graph.constructor(id).map($map),
            crate::CallableSymbolId::Finalizer(id) => $graph.finalizer(id).map($map),
            crate::CallableSymbolId::Destructor(id) => $graph.destructor(id).map($map),
            crate::CallableSymbolId::ScopeEnter(id) => $graph.scope_enter(id).map($map),
            crate::CallableSymbolId::ScopeExit(id) => $graph.scope_exit(id).map($map),
            crate::CallableSymbolId::TraitFinalizer(id) => $graph.trait_finalizer_requirement(id).map($map),
            crate::CallableSymbolId::TraitDestructor(id) => $graph.trait_destructor_requirement(id).map($map),
            crate::CallableSymbolId::TraitScopeEnter(id) => $graph.trait_scope_enter_requirement(id).map($map),
            crate::CallableSymbolId::TraitScopeExit(id) => $graph.trait_scope_exit_requirement(id).map($map),
            crate::CallableSymbolId::TraitScopeEnterFulfillment(id) => {
                $graph.trait_scope_enter_fulfillment(id).map($map)
            }
            crate::CallableSymbolId::TraitScopeExitFulfillment(id) => $graph.trait_scope_exit_fulfillment(id).map($map),
        }
    };
}

/// Names all symbols of a kind.
const fn kind_piece(kind: SymbolKind) -> TablePiece {
    TablePiece::new(TablePieceKind::SymbolsOfKind, kind as u32)
}

fn module_path_piece(owner: ModuleOwnerId, path: &ModulePathKey) -> TablePiece {
    TablePiece::of_key(TablePieceKind::ModulePath, (owner, path))
}

fn member_name_piece(owner: SymbolId, name: &str) -> TablePiece {
    TablePiece::of_key(TablePieceKind::MemberName, (owner, name))
}

fn compare_symbols<R: PartialEq, I: Copy + Into<AnySymbolId> + Ord>(
    changes: &mut ChangedPieces,
    kind: SymbolKind,
    previous: &[R],
    current: &[R],
    id: impl Fn(&R) -> I,
) {
    changes.compare(previous, current, &id, R::eq, |changes, record| {
        changes.insert(symbol_piece(id(record).into().symbol_id()));
        changes.insert(kind_piece(kind));
    });
}

/// Returns the keys whose values differ, with both values.
fn differences<'map, K: Copy + Ord, V: PartialEq>(
    previous: &'map BTreeMap<K, V>,
    current: &'map BTreeMap<K, V>,
) -> impl Iterator<Item = (K, Option<&'map V>, Option<&'map V>)> {
    let removed = previous
        .iter()
        .filter(|(key, _)| !current.contains_key(key))
        .map(|(key, value)| (*key, Some(value), None));

    current
        .iter()
        .map(|(key, value)| (*key, previous.get(key), Some(value)))
        .filter(|(_, left, right)| left != right)
        .chain(removed)
}

macro_rules! define_symbol_graph {
    ($($record:ident, $id:ident, $variant:ident, $singular:ident, $plural:ident, $relationships:ty;)+) => {
        /// An immutable deterministic identity graph for compilation-wide surface symbols.
        #[derive(Clone, Debug, Eq, PartialEq)]
        pub struct SymbolGraph {
            pub(super) roots: SymbolGraphRoots,
            pub(super) compiler_known: Arc<CompilerKnownSymbolProvider>,
            pub(super) positions: RecordPositions,
            pub(super) packages: Box<[PackageSymbol]>,
            pub(super) modules: Box<[ModuleSymbol]>,
            pub(super) module_index:
                BTreeMap<ModuleOwnerId, BTreeMap<ModulePathKey, ModuleSymbolId>>,
            pub(super) module_part_index: BTreeMap<ModulePartId, ModuleSymbolId>,
            pub(super) member_indexes: BTreeMap<AnySymbolId, MemberLookupIndex<AnySymbolId>>,
            pub(super) completion_children: BTreeMap<AnySymbolId, Box<[AnySymbolId]>>,
            pub(super) callable_parameter_default_providers: Box<[CallableParameterDefaultProviderSymbol]>,
            pub(super) struct_field_default_providers: Box<[StructFieldDefaultProviderSymbol]>,
            pub(super) union_payload_default_providers: Box<[UnionPayloadDefaultProviderSymbol]>,
            pub(super) receiver_parameters:
                Box<[ReceiverParameterSymbol]>,
            $(
                pub(super) $plural: Box<[crate::$record]>,
            )+
        }

        impl SymbolGraph {
            /// Constructs the deterministic identity skeleton for one source package.
            ///
            /// `declarations` and `syntax` must describe the same immutable source snapshot.
            pub fn build_source(
                package_identity: PackageIdentity,
                declarations: &bray_declarations::DeclarationTable,
                syntax: &SyntaxTree,
            ) -> Result<Self, SymbolGraphBuildError> {
                let compiler_known = Arc::new(CompilerKnownSymbolProvider::build());

                Self::build_source_with_provider(
                    package_identity,
                    declarations,
                    |_| syntax,
                    compiler_known,
                    None,
                )
            }

            /// Constructs one source symbol graph from a canonical compiler-known provider.
            ///
            /// `syntax` returns the tree that resolves the declarations of a source. It must describe the same source
            /// snapshot as `declarations`. A symbol that `previous` has too keeps its ID, when `declarations` continues
            /// the declarations of `previous`.
            pub fn build_source_with_provider<'syntax>(
                package_identity: PackageIdentity,
                declarations: &bray_declarations::DeclarationTable,
                syntax: impl Fn(bray_source::SourceId) -> &'syntax SyntaxTree,
                compiler_known: Arc<CompilerKnownSymbolProvider>,
                previous: Option<&Self>,
            ) -> Result<Self, SymbolGraphBuildError> {
                crate::build::build_source_symbol_graph(
                    package_identity,
                    declarations,
                    syntax,
                    compiler_known,
                    previous,
                )
            }

            /// Returns the graph with every access to a piece of the source package announced to `reader`.
            #[must_use]
            pub fn observed(mut self, reader: PieceReader) -> Self {
                self.positions.observe(reader);

                for module in &mut self.modules {
                    module.observe(reader);
                }

                self
            }

            fn read_symbols_of_kind(&self, kind: SymbolKind) {
                self.positions.read_piece(|| kind_piece(kind));
            }

            /// Adds the pieces that differ from `previous`, the graph that this one continues, to `changes`.
            pub fn compare(&self, previous: &Self, changes: &mut ChangedPieces) {
                changes.compare(
                    &previous.modules,
                    &self.modules,
                    ModuleSymbol::id,
                    ModuleSymbol::has_same_head,
                    |changes, module| {
                        changes.insert(symbol_piece(module.id().symbol_id()));
                        changes.insert(kind_piece(SymbolKind::Module));
                        changes.insert(module_path_piece(module.owner(), module.path()));

                        for part in module.module_parts() {
                            changes.insert(TablePiece::new(TablePieceKind::ModulePart, part.raw()));
                        }
                    },
                );

                compare_symbols(changes, SymbolKind::Package, &previous.packages, &self.packages, PackageSymbol::id);

                compare_symbols(
                    changes,
                    SymbolKind::ReceiverParameter,
                    &previous.receiver_parameters,
                    &self.receiver_parameters,
                    ReceiverParameterSymbol::id,
                );

                compare_symbols(
                    changes,
                    SymbolKind::CallableParameterDefaultProvider,
                    &previous.callable_parameter_default_providers,
                    &self.callable_parameter_default_providers,
                    CallableParameterDefaultProviderSymbol::id,
                );

                compare_symbols(
                    changes,
                    SymbolKind::StructFieldDefaultProvider,
                    &previous.struct_field_default_providers,
                    &self.struct_field_default_providers,
                    StructFieldDefaultProviderSymbol::id,
                );

                compare_symbols(
                    changes,
                    SymbolKind::UnionPayloadDefaultProvider,
                    &previous.union_payload_default_providers,
                    &self.union_payload_default_providers,
                    UnionPayloadDefaultProviderSymbol::id,
                );

                $(
                    compare_symbols(
                        changes,
                        SymbolKind::$variant,
                        &previous.$plural,
                        &self.$plural,
                        crate::$record::id,
                    );
                )+

                for (owner, left, right) in differences(&previous.member_indexes, &self.member_indexes) {
                    changes.insert(members_piece(owner.symbol_id()));

                    let entry_of = |index: Option<&MemberLookupIndex<AnySymbolId>>, id| {
                        index.and_then(|index| index.entry(id)).cloned()
                    };

                    for entry in [left, right].into_iter().flatten().flat_map(MemberLookupIndex::members) {
                        if entry_of(left, entry.id()) != entry_of(right, entry.id()) {
                            changes.insert(member_name_piece(owner.symbol_id(), entry.name().as_str()));
                            changes.insert(symbol_piece(entry.id().symbol_id()));
                        }
                    }
                }

                for (owner, ..) in differences(&previous.completion_children, &self.completion_children) {
                    changes.insert(members_piece(owner.symbol_id()));
                }
            }

            pub(crate) const fn source_ids(&self) -> &SourceSymbolIds {
                self.positions.source_ids()
            }

            /// Returns the forest roots.
            pub const fn roots(&self) -> &SymbolGraphRoots {
                &self.roots
            }

            /// Returns the single compiler-known environment record.
            pub fn compiler_known_environment(&self) -> &CompilerKnownEnvironmentSymbol {
                self.compiler_known.environment()
            }

            /// Returns the catalog-backed compiler-known symbol and semantic provider.
            pub fn compiler_known_provider(&self) -> &CompilerKnownSymbolProvider {
                self.compiler_known.as_ref()
            }

            pub(crate) fn available_compiler_known_symbols(
                &self,
                rule_is_available: impl Fn(bray_compiler_known::AvailabilityRule) -> bool,
            ) -> crate::AvailableCompilerKnownSymbols {
                Arc::clone(&self.compiler_known).available_symbols(rule_is_available)
            }

            /// Returns package records in stable identity order.
            pub fn packages(&self) -> &[PackageSymbol] {
                self.read_symbols_of_kind(SymbolKind::Package);

                &self.packages
            }

            /// Returns a package record through checked exact-ID access.
            pub fn package(&self, id: PackageSymbolId) -> Option<&PackageSymbol> {
                self.positions.get(&self.packages, id)
            }

            /// Returns module records in stable identity order.
            pub fn modules(&self) -> &[ModuleSymbol] {
                self.read_symbols_of_kind(SymbolKind::Module);

                &self.modules
            }

            /// Returns a module record through checked exact-ID access.
            pub fn module(&self, id: ModuleSymbolId) -> Option<&ModuleSymbol> {
                self.positions.get(&self.modules, id)
            }

            /// Returns a module by exact owner and full logical path.
            pub fn module_by_path(
                &self,
                owner: ModuleOwnerId,
                path: &ModulePathKey,
            ) -> Option<&ModuleSymbol> {
                self.positions.read_piece(|| module_path_piece(owner, path));

                self.module(*self.module_index.get(&owner)?.get(path)?)
            }

            /// Returns the logical module containing one source module contribution.
            pub fn module_for_part(&self, part: ModulePartId) -> Option<&ModuleSymbol> {
                self.positions
                    .read_piece(|| TablePiece::new(TablePieceKind::ModulePart, part.raw()));

                self.module(*self.module_part_index.get(&part)?)
            }

            /// Resolves one ordinary member with access to internal declarations.
            pub fn lookup_member(
                &self,
                owner: AnySymbolId,
                name: &str,
            ) -> MemberLookupResult<AnySymbolId> {
                self.lookup_member_with_access(owner, name, |_, _| true)
            }

            /// Resolves one ordinary member through caller-provided visibility policy.
            pub fn lookup_member_with_access(
                &self,
                owner: AnySymbolId,
                name: &str,
                is_accessible: impl FnMut(AnySymbolId, MemberVisibility) -> bool,
            ) -> MemberLookupResult<AnySymbolId> {
                self.positions
                    .read(owner.symbol_id(), |owner| member_name_piece(owner, name));

                match self.member_indexes.get(&owner) {
                    Some(index) => index.lookup_with_access(name, is_accessible),
                    None => self.compiler_known.lookup_member_with_access(
                        owner,
                        name,
                        is_accessible,
                    ),
                }
            }

            /// Returns the ordinary members of one source or compiler-known owner in enumeration order.
            pub fn members(&self, owner: AnySymbolId) -> &[crate::MemberEntry<AnySymbolId>] {
                self.positions.read(owner.symbol_id(), members_piece);

                match self.member_indexes.get(&owner) {
                    Some(index) => index.members(),
                    None => self.compiler_known.members(owner),
                }
            }

            /// Returns one source or compiler-known member's ordinary name.
            pub fn member_name(&self, member: AnySymbolId) -> Option<&crate::SymbolName> {
                let owner = self.containing_symbol(member)?;

                self.member_indexes
                    .get(&owner)
                    .and_then(|index| index.name(member))
                    .or_else(|| self.compiler_known.member_name(owner, member))
                    .or_else(|| match member {
                        AnySymbolId::CallableParameter(parameter) => self
                            .callable_parameter(parameter)
                            .and_then(crate::CallableParameterSymbol::generated_name),
                        AnySymbolId::PredicateParameter(parameter) => self
                            .predicate_parameter(parameter)
                            .and_then(crate::PredicateParameterSymbol::generated_name),
                        _ => None,
                    })
            }

            /// Returns one source or compiler-known member's immutable lookup entry.
            pub fn member_entry(
                &self,
                member: AnySymbolId,
            ) -> Option<&crate::MemberEntry<AnySymbolId>> {
                let owner = self.containing_symbol(member)?;

                self.member_indexes
                    .get(&owner)
                    .and_then(|index| index.entry(member))
                    .or_else(|| self.compiler_known.member_entry(owner, member))
            }

            /// Returns the semantic identity introduced by a declaration when it creates one.
            pub fn symbol_for_declaration(&self, declaration: DeclarationId) -> Option<AnySymbolId> {
                self.positions.symbol_for_declaration(declaration)
            }

            /// Returns the source syntax anchor that introduced one exact symbol.
            pub fn declaration_syntax_anchor(&self, symbol: AnySymbolId) -> Option<SyntaxAnchor> {
                match symbol {
                    $(AnySymbolId::$variant(id) => self.$singular(id)?.syntax_anchor(),)+
                    _ => None,
                }
            }

            /// Returns one exact symbol's stable semantic key.
            pub fn symbol_key(&self, symbol: AnySymbolId) -> Option<&crate::SymbolKey> {
                match symbol {
                    AnySymbolId::CompilerKnownEnvironment(id) =>
                        SymbolProvider::<CompilerKnownEnvironmentSymbolId>::symbol(
                            self.compiler_known.as_ref(),
                            id,
                        ).map(CompilerKnownEnvironmentSymbol::key),
                    _ => symbol_key_from_provider(self, symbol),
                }
            }

            /// Returns the synthesized runtime-default provider for one defaultable symbol.
            pub fn runtime_default_provider(
                &self,
                symbol: AnySymbolId,
            ) -> Option<AnySymbolId> {
                match symbol {
                    AnySymbolId::CallableParameter(id) => {
                        self.callable_parameter(id)?.default_provider().map(Into::into)
                    }
                    AnySymbolId::StructField(id) => {
                        self.struct_field(id)?.default_provider().map(Into::into)
                    }
                    AnySymbolId::UnionPayloadField(id) => {
                        self.union_payload_field(id)?.default_provider().map(Into::into)
                    }
                    _ => None,
                }
            }

            /// Returns one callable's written parameters and optional receiver.
            pub fn callable_parameters_and_receiver(
                &self,
                callable: crate::CallableSymbolId,
            ) -> Option<(
                &[crate::CallableParameterSymbolId],
                Option<ReceiverParameterSymbolId>,
            )> {
                map_callable_symbol!(self, callable, |symbol| (
                    symbol.parameters(),
                    symbol.receiver()
                ))
            }

            /// Returns one predicate definition's parameters in declaration order.
            pub fn predicate_definition_parameters(
                &self,
                predicate: crate::PredicateDefinitionSymbolId,
            ) -> Option<&[crate::PredicateParameterSymbolId]> {
                match predicate {
                    crate::PredicateDefinitionSymbolId::Predicate(id) => {
                        self.predicate(id).map(|symbol| symbol.parameters())
                    }
                    crate::PredicateDefinitionSymbolId::TraitMember(id) => self
                        .trait_predicate_member(id)
                        .map(|symbol| symbol.parameters()),
                    crate::PredicateDefinitionSymbolId::TraitFulfillment(id) => self
                        .trait_predicate_fulfillment(id)
                        .map(|symbol| symbol.parameters()),
                }
            }

            /// Returns whether this graph owns an exact stable symbol key.
            pub fn contains_symbol_key(&self, key: &crate::SymbolKey) -> bool {
                self.symbol_for_key(key).is_some()
            }

            /// Returns the exact compilation-local symbol identified by a stable key.
            pub fn symbol_for_key(&self, key: &crate::SymbolKey) -> Option<AnySymbolId> {
                let symbol = match key.data() {
                    SymbolKeyData::Root(root) => self.root_for_key(root)?.into_any(),
                    SymbolKeyData::Module { owner, path } => {
                        self.module_by_path(self.root_for_key(owner)?, path)?.id().into()
                    }
                    SymbolKeyData::CompilerKnownDeclaration { key, .. } => {
                        self.compiler_known.untyped_declaration_symbol(key)?
                    }
                    SymbolKeyData::SourceDeclaration { declaration, .. } => {
                        self.symbol_for_declaration(*declaration)?
                    }
                    SymbolKeyData::Synthesized(synthesized) => {
                        let subject = self.symbol_for_key(synthesized.subject())?;

                        return self.declaration_children(subject).iter().copied().find(|child| {
                            child.kind() == synthesized.kind() && self.symbol_key(*child) == Some(key)
                        });
                    }
                    SymbolKeyData::External(_) => return None,
                };

                // A declaration of another source snapshot can have the same ID.
                (self.symbol_key(symbol) == Some(key)).then_some(symbol)
            }

            fn root_for_key(&self, key: &SymbolRootKey) -> Option<ModuleOwnerId> {
                match key {
                    SymbolRootKey::CompilerKnownEnvironment => Some(self.compiler_known.environment().id().into()),
                    SymbolRootKey::Package(identity) => self
                        .packages()
                        .iter()
                        .find(|package| package.identity() == identity)
                        .map(|package| package.id().into()),
                }
            }

            /// Returns the immediate semantic container of one symbol when it has one.
            pub fn containing_symbol(&self, symbol: AnySymbolId) -> Option<AnySymbolId> {
                containing_symbol_from_provider(self, symbol)
            }

            /// Returns the logical module containing one declaration or synthesized symbol.
            pub fn containing_module(&self, mut symbol: AnySymbolId) -> Option<&ModuleSymbol> {
                loop {
                    if let AnySymbolId::Module(module) = symbol {
                        return self.module(module);
                    }

                    symbol = self.containing_symbol(symbol)?;
                }
            }

            /// Returns whether an exact symbol's introducing syntax contains parser recovery.
            pub fn symbol_is_recovered(&self, symbol: AnySymbolId) -> Option<bool> {
                match symbol {
                    AnySymbolId::CompilerKnownEnvironment(id) =>
                        (self.compiler_known.environment().id() == id).then_some(false),
                    AnySymbolId::Package(id) => self.positions.get(&self.packages, id).map(|_| false),
                    AnySymbolId::Module(id) => self.positions.get(&self.modules, id).map(ModuleSymbol::is_recovered),
                    AnySymbolId::CallableParameterDefaultProvider(id) => self.positions.get(&self.callable_parameter_default_providers, id)
                        .map(|_| false),
                    AnySymbolId::StructFieldDefaultProvider(id) => self.positions.get(&self.struct_field_default_providers, id)
                        .map(|_| false),
                    AnySymbolId::UnionPayloadDefaultProvider(id) => self.positions.get(&self.union_payload_default_providers, id)
                        .map(|_| false),
                    AnySymbolId::ReceiverParameter(id) => {
                        self.positions.get(&self.receiver_parameters, id).map(|_| false)
                    }
                    $(AnySymbolId::$variant(id) => self.$singular(id).map(crate::$record::is_recovered),)+
                }
            }

            /// Returns one symbol's directly owned declaration-surface children in stable order.
            pub fn declaration_children(&self, symbol: AnySymbolId) -> &[AnySymbolId] {
                self.positions.read(symbol.symbol_id(), members_piece);

                self.completion_children
                    .get(&symbol)
                    .map(Box::as_ref)
                    .unwrap_or_else(|| self.compiler_known.completion_children(symbol))
            }

            pub(crate) fn completion_children(&self, symbol: AnySymbolId) -> &[AnySymbolId] {
                self.declaration_children(symbol)
            }

            pub(crate) fn contains_symbol(&self, symbol: AnySymbolId) -> bool {
                match symbol {
                    AnySymbolId::CompilerKnownEnvironment(id) => {
                        self.compiler_known.environment().id() == id
                    }
                    AnySymbolId::Package(id) => self.positions.get(&self.packages, id).is_some(),
                    AnySymbolId::Module(id) => self.positions.get(&self.modules, id).is_some(),
                    AnySymbolId::CallableParameterDefaultProvider(id) => {
                        self.positions.get(&self.callable_parameter_default_providers, id).is_some()
                    }
                    AnySymbolId::StructFieldDefaultProvider(id) => {
                        self.positions.get(&self.struct_field_default_providers, id).is_some()
                    }
                    AnySymbolId::UnionPayloadDefaultProvider(id) => {
                        self.positions.get(&self.union_payload_default_providers, id).is_some()
                    }
                    AnySymbolId::ReceiverParameter(id) => {
                        self.positions.get(&self.receiver_parameters, id).is_some()
                    }
                    $(AnySymbolId::$variant(id) => self.positions.get(&self.$plural, id).is_some(),)+
                }
            }

            /// Returns synthesized receiver parameters in stable ID order.
            pub fn receiver_parameters(&self) -> &[ReceiverParameterSymbol] {
                self.read_symbols_of_kind(SymbolKind::ReceiverParameter);

                &self.receiver_parameters
            }

            /// Returns a receiver parameter through checked exact-ID access.
            pub fn receiver_parameter(
                &self,
                id: ReceiverParameterSymbolId,
            ) -> Option<&ReceiverParameterSymbol> {
                self.positions.get(&self.receiver_parameters, id)
            }

            /// Returns synthesized callable-parameter default providers in stable ID order.
            pub fn callable_parameter_default_providers(
                &self,
            ) -> &[CallableParameterDefaultProviderSymbol] {
                self.read_symbols_of_kind(SymbolKind::CallableParameterDefaultProvider);

                &self.callable_parameter_default_providers
            }

            /// Returns a callable-parameter provider through checked exact-ID access.
            pub fn callable_parameter_default_provider(
                &self,
                id: CallableParameterDefaultProviderSymbolId,
            ) -> Option<&CallableParameterDefaultProviderSymbol> {
                self.positions.get(&self.callable_parameter_default_providers, id)
            }

            /// Returns synthesized struct-field default providers in stable ID order.
            pub fn struct_field_default_providers(&self) -> &[StructFieldDefaultProviderSymbol] {
                self.read_symbols_of_kind(SymbolKind::StructFieldDefaultProvider);

                &self.struct_field_default_providers
            }

            /// Returns a struct-field provider through checked exact-ID access.
            pub fn struct_field_default_provider(
                &self,
                id: StructFieldDefaultProviderSymbolId,
            ) -> Option<&StructFieldDefaultProviderSymbol> {
                self.positions.get(&self.struct_field_default_providers, id)
            }

            /// Returns synthesized union-payload default providers in stable ID order.
            pub fn union_payload_default_providers(
                &self,
            ) -> &[UnionPayloadDefaultProviderSymbol] {
                self.read_symbols_of_kind(SymbolKind::UnionPayloadDefaultProvider);

                &self.union_payload_default_providers
            }

            /// Returns a union-payload provider through checked exact-ID access.
            pub fn union_payload_default_provider(
                &self,
                id: UnionPayloadDefaultProviderSymbolId,
            ) -> Option<&UnionPayloadDefaultProviderSymbol> {
                self.positions.get(&self.union_payload_default_providers, id)
            }

            $(
                #[doc = concat!("Returns all `", stringify!($variant), "` records in stable identity order.")]
                pub fn $plural(&self) -> &[crate::$record] {
                    self.read_symbols_of_kind(SymbolKind::$variant);

                    &self.$plural
                }

                #[doc = concat!("Returns a `", stringify!($variant), "` record through checked exact-ID access.")]
                pub fn $singular(&self, id: crate::$id) -> Option<&crate::$record> {
                    self.positions.get(&self.$plural, id)
                        .or_else(|| {
                            SymbolProvider::<crate::$id>::symbol(
                                self.compiler_known.as_ref(),
                                id,
                            )
                        })
                }
            )+
        }

        $(
            impl SymbolRecordId for crate::$id {
                type Record = crate::$record;
            }

            impl SymbolProvider<crate::$id> for SymbolGraph {
                fn symbol(&self, id: crate::$id) -> Option<&crate::$record> {
                    self.$singular(id)
                }
            }
        )+

    };
}

macro_rules! impl_symbol_graph_provider {
    ($id:ty, $record:ty, $access:ident) => {
        impl SymbolRecordId for $id {
            type Record = $record;
        }

        impl SymbolProvider<$id> for SymbolGraph {
            fn symbol(&self, id: $id) -> Option<&$record> {
                self.$access(id)
            }
        }
    };
}

impl SymbolRecordId for CompilerKnownEnvironmentSymbolId {
    type Record = CompilerKnownEnvironmentSymbol;
}

impl SymbolProvider<CompilerKnownEnvironmentSymbolId> for SymbolGraph {
    fn symbol(&self, id: CompilerKnownEnvironmentSymbolId) -> Option<&CompilerKnownEnvironmentSymbol> {
        SymbolProvider::<CompilerKnownEnvironmentSymbolId>::symbol(self.compiler_known.as_ref(), id)
    }
}

impl_symbol_graph_provider!(PackageSymbolId, PackageSymbol, package);
impl_symbol_graph_provider!(ModuleSymbolId, ModuleSymbol, module);
impl_symbol_graph_provider!(ReceiverParameterSymbolId, ReceiverParameterSymbol, receiver_parameter);
impl_symbol_graph_provider!(
    CallableParameterDefaultProviderSymbolId,
    CallableParameterDefaultProviderSymbol,
    callable_parameter_default_provider
);
impl_symbol_graph_provider!(
    StructFieldDefaultProviderSymbolId,
    StructFieldDefaultProviderSymbol,
    struct_field_default_provider
);
impl_symbol_graph_provider!(
    UnionPayloadDefaultProviderSymbolId,
    UnionPayloadDefaultProviderSymbol,
    union_payload_default_provider
);

for_each_declaration_symbol!(define_symbol_graph);

#[cfg(test)]
mod tests {
    use crate::{AnySymbolId, PackageIdentity, SymbolGraph, SymbolOrigin};

    #[test]
    fn graph_types_are_send_and_sync() {
        fn assert_send_sync<T: Send + Sync>() {}

        assert_send_sync::<SymbolGraph>();
        assert_send_sync::<super::SymbolGraphRoots>();
    }

    #[test]
    fn every_symbol_is_found_by_its_key() {
        let source = "module app.parts;\n\
            struct Pair<T>\n{\n    first: T;\n    second: i32 = 2;\n}\n\
            union Shape\n{\n    Circle(radius: i32 = 1);\n    Empty;\n}\n\
            trait Sized\n{\n    func size() -> i32;\n}\n\
            impl<T> Sized for Pair<T>\n{\n    func size() -> i32\n    {\n        return 1;\n    }\n}\n\
            predicate Small(value: i32) = value < 3;\n\
            func main(value: i32 = 1)\n{\n}\n";

        let table = crate::test_support::declaration_table(&[source]);
        let package = PackageIdentity::try_new("test.package").expect("the package identity must be valid");
        let syntax = bray_syntax::SyntaxTree::compilation_unit([]);
        let graph = SymbolGraph::build_source(package, &table, &syntax).expect("the symbol graph must build");

        assert!(
            graph
                .receiver_parameters()
                .iter()
                .any(|receiver| receiver.key().package_identity().is_some())
        );

        for symbol in graph.symbols() {
            let key = graph.symbol_key(symbol).expect("each symbol must have a key");

            assert_eq!(graph.symbol_for_key(key), Some(symbol), "{key:?}");
        }
    }

    #[test]
    fn erased_symbol_access_resolves_keys_owners_and_runtime_default_providers() {
        let table = crate::test_support::declaration_table(&[concat!(
            "module app;\n",
            "func main(value: i32 = 1)\n",
            "{\n",
            "}\n",
        )]);

        let Some(package) = PackageIdentity::try_new("test.package") else {
            panic!("test package identity must be valid");
        };

        let syntax = bray_syntax::SyntaxTree::compilation_unit([]);

        let graph = match SymbolGraph::build_source(package, &table, &syntax) {
            Ok(graph) => graph,
            Err(error) => panic!("test symbol graph must build: {error:?}"),
        };

        let Some(function) = graph
            .functions()
            .iter()
            .find(|function| function.origin() == SymbolOrigin::Source)
        else {
            panic!("test source must declare one function");
        };

        let Some(parameter) = graph
            .callable_parameters()
            .iter()
            .find(|parameter| parameter.origin() == SymbolOrigin::Source)
        else {
            panic!("test source must declare one callable parameter");
        };

        let Some(source_module) = graph.modules().iter().find(|module| module.origin() == SymbolOrigin::Source) else {
            panic!("test source must produce one source module");
        };

        let Some(compiler_known_module) = graph
            .modules()
            .iter()
            .find(|module| module.origin() == SymbolOrigin::CompilerKnown)
        else {
            panic!("generated catalog must produce a compiler-known module");
        };

        let Some(provider_id) = parameter.default_provider() else {
            panic!("defaulted parameter must retain its provider ID");
        };

        let Some(provider) = graph.runtime_default_provider(parameter.id().into()) else {
            panic!("defaulted parameter must have a runtime-default provider");
        };

        assert_eq!(graph.symbol_key(AnySymbolId::from(function.id())), Some(function.key()));

        assert_eq!(graph.symbol_for_key(function.key()), Some(function.id().into()));

        assert_eq!(
            graph.containing_symbol(source_module.id().into()),
            Some(source_module.owner().into_any())
        );

        assert_eq!(
            graph.containing_symbol(compiler_known_module.id().into()),
            Some(compiler_known_module.owner().into_any())
        );

        assert_eq!(provider, provider_id.into());

        assert_eq!(
            graph.symbol_key(provider),
            graph
                .callable_parameter_default_provider(provider_id)
                .map(crate::CallableParameterDefaultProviderSymbol::key)
        );

        assert_eq!(graph.symbol_origin(function.id().into()), Some(SymbolOrigin::Source));

        assert_eq!(graph.symbol_declaration(function.id().into()), function.declaration());

        assert_eq!(graph.symbols().filter(|symbol| *symbol == provider).count(), 1);
    }
}
