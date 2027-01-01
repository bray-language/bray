use std::collections::BTreeMap;

use super::super::table::KnownSymbolTable;
use super::CompilerKnownSymbolProvider;
use super::declaration::CatalogDeclaration;
use crate::{
    AnySymbolId, ExactSymbolId, ImplementationSymbolId, MemberEntry, MemberLookupIndex, MemberLookupResult,
    MemberValidity, MemberVisibility, NamedTypeSymbolId, SymbolKind, SymbolName, TraitSymbolId,
};

pub(super) fn add_member_entry(
    entries: &mut BTreeMap<AnySymbolId, Vec<MemberEntry<AnySymbolId>>>,
    declaration: &CatalogDeclaration,
    owner: AnySymbolId,
) {
    if declaration.descriptor.signature().is_internal() {
        return;
    }

    let Some(name) = member_name(declaration).and_then(SymbolName::try_new) else {
        return;
    };

    entries.entry(owner).or_default().push(MemberEntry::new(
        declaration.symbol,
        name,
        MemberVisibility::Public,
        MemberValidity::Valid,
    ));
}

pub(super) fn build_member_indexes(
    entries: BTreeMap<AnySymbolId, Vec<MemberEntry<AnySymbolId>>>,
) -> KnownSymbolTable<MemberLookupIndex<AnySymbolId>> {
    entries
        .into_iter()
        .map(|(owner, entries)| {
            let index = match MemberLookupIndex::new(entries) {
                Ok(index) => index,
                Err(_) => panic!("compiler-known member entries must have distinct identities"),
            };

            (owner, index)
        })
        .collect()
}

impl CompilerKnownSymbolProvider {
    /// Resolves a hidden type name for binding compiler-owned declaration surfaces.
    /// Ordinary source lookup does not consult this index.
    pub fn internal_type(&self, name: &str) -> Option<NamedTypeSymbolId> {
        self.internal_types.get(name).copied()
    }

    /// Returns the name of a hidden compiler-owned type, which has no ordinary member name.
    pub fn internal_type_name(&self, ty: NamedTypeSymbolId) -> Option<&SymbolName> {
        self.internal_types
            .iter()
            .find_map(|(name, internal)| (*internal == ty).then_some(name))
    }

    /// Returns one compiler-known member's ordinary name.
    pub fn member_name(&self, owner: AnySymbolId, member: AnySymbolId) -> Option<&SymbolName> {
        self.member_indexes.get(owner).and_then(|index| index.name(member))
    }

    /// Returns the ordinary members of one compiler-known owner in enumeration order.
    pub fn members(&self, owner: AnySymbolId) -> &[MemberEntry<AnySymbolId>] {
        self.member_indexes.get(owner).map_or(&[], MemberLookupIndex::members)
    }

    pub(crate) fn member_entry(&self, owner: AnySymbolId, member: AnySymbolId) -> Option<&MemberEntry<AnySymbolId>> {
        self.member_indexes.get(owner).and_then(|index| index.entry(member))
    }

    /// Resolves one compiler-known ordinary member through caller-provided visibility policy.
    pub fn lookup_member_with_access(
        &self,
        owner: AnySymbolId,
        name: &str,
        is_accessible: impl FnMut(AnySymbolId, MemberVisibility) -> bool,
    ) -> MemberLookupResult<AnySymbolId> {
        self.member_indexes.get(owner).map_or(MemberLookupResult::NotFound, |index| {
            index.lookup_with_access(name, is_accessible)
        })
    }
}

/// Returns the hidden types by name.
pub(super) fn internal_types(declarations: &[CatalogDeclaration]) -> BTreeMap<SymbolName, NamedTypeSymbolId> {
    let mut types = BTreeMap::new();

    for declaration in declarations {
        let ty = match declaration.symbol {
            AnySymbolId::Struct(ty) => NamedTypeSymbolId::Struct(ty),
            AnySymbolId::Union(ty) => NamedTypeSymbolId::Union(ty),
            _ => continue,
        };

        if !declaration.descriptor.signature().is_internal() {
            continue;
        }

        let name = member_name(declaration)
            .and_then(SymbolName::try_new)
            .expect("compiler-known hidden type has a declaration name");

        assert!(
            types.insert(name.clone(), ty).is_none(),
            "compiler-owned hidden type names are unique: {name:?}"
        );
    }

    types
}

/// Returns the trait of each implementation that has one.
pub(super) fn implemented_traits(
    declarations: &[CatalogDeclaration],
) -> BTreeMap<ImplementationSymbolId, TraitSymbolId> {
    let mut traits = BTreeMap::new();

    for declaration in declarations {
        let Some(definition) = TraitSymbolId::try_from_any(declaration.symbol) else {
            continue;
        };

        let name = member_name(declaration).expect("a compiler-known trait has a declaration name");

        assert!(
            traits.insert(name, definition).is_none(),
            "compiler-known trait names are unique: {name}"
        );
    }

    declarations
        .iter()
        .filter_map(|CatalogDeclaration { descriptor, symbol, .. }| {
            let implementation = ImplementationSymbolId::try_from_any(*symbol)?;
            let name = descriptor.signature().implemented_trait()?;

            let definition = traits
                .get(name)
                .unwrap_or_else(|| panic!("a compiler-known implementation has a compiler-known trait: {name}"));

            Some((implementation, *definition))
        })
        .collect()
}

/// Returns the name of a declaration, or nothing when its kind has none.
pub(super) fn member_name(declaration: &CatalogDeclaration) -> Option<&'static str> {
    if matches!(
        declaration.symbol.kind(),
        SymbolKind::InherentImplementation
            | SymbolKind::UnnamedTraitImplementation
            | SymbolKind::ImplementationOverload
            | SymbolKind::Constructor
            | SymbolKind::Finalizer
            | SymbolKind::Destructor
            | SymbolKind::ScopeEnter
            | SymbolKind::ScopeExit
            | SymbolKind::TraitFinalizerRequirement
            | SymbolKind::TraitDestructorRequirement
            | SymbolKind::TraitScopeEnterRequirement
            | SymbolKind::TraitScopeExitRequirement
            | SymbolKind::TraitScopeEnterFulfillment
            | SymbolKind::TraitScopeExitFulfillment
    ) {
        return None;
    }

    declaration.descriptor.signature().first_name()
}
