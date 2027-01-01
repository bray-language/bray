use bray_compiler_known::{
    CatalogDeclarationKind, CatalogDeclarationSignature, CatalogDeclarationSurfaceSyntax, CatalogScopeLocation,
    CompilerKnownCatalog, CompilerKnownDeclarationDescriptor, CompilerKnownDeclarationId, CompilerKnownDeclarationKey,
    CompilerKnownDeclarationOwner,
};

use crate::allocator::CompilerKnownSymbolIds;
use crate::build::declaration_symbol_id;
use crate::surface_kind::declaration_symbol_kind;
use crate::{AnySymbolId, SymbolKey, SymbolKind, SymbolOrigin};

/// The symbols of the catalog declarations.
///
/// Both have the order of the declaration keys and both are numbered without gaps, so either one gives the other
/// without a search.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(in crate::compiler_known) struct CatalogSymbols {
    catalog: &'static CompilerKnownCatalog,
    symbols: Box<[AnySymbolId]>,
}

impl CatalogSymbols {
    pub(super) fn allocate(catalog: &'static CompilerKnownCatalog, ids: &mut CompilerKnownSymbolIds) -> Self {
        let symbols = catalog
            .compiler_known_declarations()
            .iter()
            .map(|descriptor| {
                let kind = symbol_kind(catalog, descriptor);

                declaration_symbol_id(ids.next(), kind)
                    .unwrap_or_else(|| panic!("a catalog declaration has a symbol of its own: {descriptor:?}"))
            })
            .collect();

        Self { catalog, symbols }
    }

    pub(in crate::compiler_known) const fn catalog(&self) -> &'static CompilerKnownCatalog {
        self.catalog
    }

    /// Returns the symbols in the order of the declaration keys.
    pub(super) fn symbols(&self) -> &[AnySymbolId] {
        &self.symbols
    }

    pub(in crate::compiler_known) fn symbol(&self, declaration: CompilerKnownDeclarationId) -> AnySymbolId {
        declaration
            .to_index()
            .and_then(|index| self.symbols.get(index))
            .copied()
            .unwrap_or_else(|| panic!("a declaration ID comes from the catalog: {declaration:?}"))
    }

    pub(super) fn symbol_by_key(&self, key: &CompilerKnownDeclarationKey) -> Option<AnySymbolId> {
        self.catalog
            .compiler_known_declaration_by_key(key)
            .map(|descriptor| self.symbol(descriptor.id()))
    }

    pub(super) fn declaration(&self, symbol: AnySymbolId) -> Option<CompilerKnownDeclarationId> {
        let first = self.symbols.first()?.symbol_id();
        let declaration = CompilerKnownDeclarationId::new(symbol.symbol_id().raw().checked_sub(first.raw())?);

        (self.symbols.get(declaration.to_index()?) == Some(&symbol)).then_some(declaration)
    }

    pub(super) fn descriptor(
        &self,
        declaration: CompilerKnownDeclarationId,
    ) -> (
        &'static CompilerKnownDeclarationDescriptor,
        &'static CatalogDeclarationSurfaceSyntax,
    ) {
        let descriptor = self
            .catalog
            .compiler_known_declaration(declaration)
            .unwrap_or_else(|| panic!("a declaration ID comes from the catalog: {declaration:?}"));

        let surface = self
            .catalog
            .declaration_surface(descriptor.surface())
            .unwrap_or_else(|| panic!("a catalog declaration has its syntax: {descriptor:?}"));

        (descriptor, surface)
    }

    /// Returns all declarations in the order of their keys.
    pub(super) fn declarations(&self) -> Vec<CatalogDeclaration> {
        self.catalog
            .compiler_known_declarations()
            .iter()
            .zip(&self.symbols)
            .map(|(descriptor, symbol)| {
                let (descriptor, surface) = self.descriptor(descriptor.id());

                // A symbol key shares the text of the catalog key.
                let key = SymbolKey::compiler_known_declaration(descriptor.key().clone(), symbol.kind())
                    .unwrap_or_else(|| panic!("a catalog declaration has a symbol key: {descriptor:?}"));

                CatalogDeclaration {
                    descriptor,
                    surface,
                    symbol: *symbol,
                    key,
                    signature: surface.signature(),
                }
            })
            .collect()
    }
}

/// One declaration of the catalog with its symbol and what its syntax says.
pub(super) struct CatalogDeclaration {
    pub(super) descriptor: &'static CompilerKnownDeclarationDescriptor,
    pub(super) surface: &'static CatalogDeclarationSurfaceSyntax,
    pub(super) symbol: AnySymbolId,
    pub(super) key: SymbolKey,
    pub(super) signature: CatalogDeclarationSignature,
}

impl CatalogDeclaration {
    pub(super) const fn origin(&self) -> SymbolOrigin {
        if self.descriptor.implementation_hook().is_some() {
            SymbolOrigin::CompilerProvided
        } else {
            SymbolOrigin::CompilerKnown
        }
    }
}

fn symbol_kind(catalog: &CompilerKnownCatalog, descriptor: &CompilerKnownDeclarationDescriptor) -> SymbolKind {
    if descriptor.kind() == CatalogDeclarationKind::TrustedCapability {
        return SymbolKind::TrustedCapability;
    }

    let owner = match descriptor.owner() {
        CompilerKnownDeclarationOwner::Scope(scope) => {
            let scope = catalog
                .compiler_known_scope(scope)
                .unwrap_or_else(|| panic!("the scope of a declaration is in the catalog: {descriptor:?}"));

            match scope.location() {
                CatalogScopeLocation::Ambient => SymbolKind::CompilerKnownEnvironment,
                CatalogScopeLocation::Module(_) => SymbolKind::Module,
            }
        }
        CompilerKnownDeclarationOwner::Declaration(owner) => {
            let owner = catalog
                .compiler_known_declaration(owner)
                .unwrap_or_else(|| panic!("the owner of a declaration is in the catalog: {descriptor:?}"));

            symbol_kind(catalog, owner)
        }
    };

    let surface = descriptor
        .kind()
        .try_into()
        .unwrap_or_else(|_| panic!("a catalog declaration has the syntax of a declaration: {descriptor:?}"));

    declaration_symbol_kind(surface, owner)
}

#[cfg(test)]
mod tests {
    use bray_compiler_known::CatalogDeclarationKind;

    use crate::compiler_known::test_support::build_provider;
    use crate::{AnySymbolId, StructSymbolId, UnionSymbolId};

    #[test]
    fn declarations_and_their_symbols_give_each_other() {
        let provider = build_provider();
        let descriptors = provider.catalog().compiler_known_declarations();

        assert_eq!(descriptors.len(), provider.declaration_symbols().len());

        for (descriptor, symbol) in descriptors.iter().zip(provider.declaration_symbols()) {
            assert_eq!(provider.declaration_id(*symbol), Some(descriptor.id()));
            assert_eq!(provider.untyped_declaration_symbol(descriptor.key()), Some(*symbol));
        }
    }

    #[test]
    fn the_keys_of_variants_have_the_order_of_their_declarations() {
        let provider = build_provider();

        let variants = provider
            .catalog()
            .compiler_known_declarations()
            .iter()
            .filter(|descriptor| descriptor.kind() == CatalogDeclarationKind::UnionVariant)
            .collect::<Vec<_>>();

        assert!(!variants.is_empty());

        for (index, earlier) in variants.iter().enumerate() {
            let later = variants[index + 1..].iter().find(|later| later.owner() == earlier.owner());

            // The variant index of a value comes from this order.
            if let Some(later) = later {
                let [earlier_start, later_start] =
                    [earlier, later].map(|variant| variant.surface().anchor().range().start());

                assert!(
                    earlier_start < later_start,
                    "{:?} comes before {:?}",
                    later.key(),
                    earlier.key()
                );
            }
        }
    }

    #[test]
    fn a_symbol_of_another_kind_has_no_declaration() {
        let provider = build_provider();

        let structure = provider
            .declaration_symbols()
            .iter()
            .find_map(|symbol| match symbol {
                AnySymbolId::Struct(id) => Some(*id),
                _ => None,
            })
            .expect("the catalog declares structs");

        let union = UnionSymbolId::from_symbol_id(structure.symbol_id());
        let next = StructSymbolId::from_symbol_id(crate::SymbolId::new(u32::MAX));

        assert_eq!(provider.declaration_id(union.into()), None);
        assert_eq!(provider.declaration_id(next.into()), None);
        assert_eq!(provider.declaration_id(provider.environment().id().into()), None);
    }
}
