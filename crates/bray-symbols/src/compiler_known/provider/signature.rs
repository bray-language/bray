use std::collections::BTreeMap;

use bray_compiler_known::{CatalogDeclarationSignature, CatalogGenericParameter, CatalogGenericParameterKind};

use super::declaration::CatalogDeclaration;
use super::implementation::next_symbol_id;
use crate::allocator::SymbolIdAllocator;
use crate::build::{declaration_symbol_id, receiver_owner};
use crate::record::{DeclarationSymbolIdentity, ReceiverParameterSymbol};
use crate::{
    AnySymbolId, ReceiverParameterSymbolId, SymbolKey, SymbolKind, SymbolName, SymbolOrdinal, SynthesizedSymbolKey,
};

pub(super) struct CompilerKnownSignatureSymbols {
    pub(super) declarations: Vec<(AnySymbolId, DeclarationSymbolIdentity)>,
    pub(super) receivers: Vec<ReceiverParameterSymbol>,
    /// Each parameter with its declaration, in the order in which the parameters of a declaration are completed.
    pub(super) children: Vec<(AnySymbolId, AnySymbolId)>,
}

pub(super) fn allocate_signature_symbols(
    catalog_declarations: &[CatalogDeclaration],
    allocator: &mut SymbolIdAllocator,
) -> CompilerKnownSignatureSymbols {
    let mut declarations = Vec::new();
    let mut receivers = Vec::new();
    let mut children = Vec::new();

    let declared_names = declared_names(catalog_declarations);

    for declaration in catalog_declarations {
        let CatalogDeclaration {
            descriptor,
            symbol: owner,
            key: owner_key,
            signature,
            ..
        } = declaration;

        if owner.kind() == SymbolKind::TrustedCapability {
            continue;
        }

        // The receiver is completed after the generic parameters and before the others.
        let mut generic_children = Vec::new();
        let mut other_children = Vec::new();

        for SignatureChild { kind, ordinal, name } in signature_children(signature, &declared_names) {
            let symbol = declaration_symbol_id(next_symbol_id(allocator), kind.symbol_kind())
                .expect("the kind of a parameter has symbols of its own");

            // Each child key owns the shared immutable identity of its declaration owner.
            let key = SymbolKey::synthesized(kind.key(owner_key.clone(), ordinal));

            let identity = match name {
                Some(name) => DeclarationSymbolIdentity::compiler_known_parameter(
                    key,
                    *owner,
                    descriptor.id(),
                    descriptor.surface(),
                    declaration.origin(),
                    name,
                ),
                None => DeclarationSymbolIdentity::compiler_known(
                    key,
                    *owner,
                    descriptor.id(),
                    descriptor.surface(),
                    declaration.origin(),
                ),
            };

            match kind {
                SignatureChildKind::GenericType
                | SignatureChildKind::GenericConst
                | SignatureChildKind::InferredType
                | SignatureChildKind::InferredConst => generic_children.push(symbol),
                SignatureChildKind::Callable | SignatureChildKind::Predicate => other_children.push(symbol),
            }

            declarations.push((symbol, identity));
        }

        let receiver = receiver_owner(*owner, signature.is_static()).map(|callable| {
            let id = ReceiverParameterSymbolId::from_symbol_id(next_symbol_id(allocator));

            // The receiver key independently owns the same immutable declaration identity.
            let key = SymbolKey::synthesized(SynthesizedSymbolKey::receiver_parameter(owner_key.clone()));

            receivers.push(ReceiverParameterSymbol::new(id, key, callable));

            AnySymbolId::from(id)
        });

        children.extend(
            generic_children
                .into_iter()
                .chain(receiver)
                .chain(other_children)
                .map(|child| (child, *owner)),
        );
    }

    CompilerKnownSignatureSymbols { declarations, receivers, children }
}

#[derive(Clone)]
struct SignatureChild {
    kind: SignatureChildKind,
    ordinal: SymbolOrdinal,
    name: Option<SymbolName>,
}

#[derive(Clone, Copy)]
enum SignatureChildKind {
    GenericType,
    GenericConst,
    Callable,
    Predicate,
    InferredType,
    InferredConst,
}

impl SignatureChildKind {
    const fn symbol_kind(self) -> SymbolKind {
        match self {
            Self::GenericType => SymbolKind::GenericTypeParameter,
            Self::GenericConst => SymbolKind::GenericConstParameter,
            Self::Callable => SymbolKind::CallableParameter,
            Self::Predicate => SymbolKind::PredicateParameter,
            Self::InferredType => SymbolKind::GenericTypeParameter,
            Self::InferredConst => SymbolKind::GenericConstParameter,
        }
    }

    fn key(self, owner: SymbolKey, ordinal: SymbolOrdinal) -> SynthesizedSymbolKey {
        match self {
            Self::GenericType => SynthesizedSymbolKey::declared_generic_type_parameter(owner, ordinal),
            Self::GenericConst => SynthesizedSymbolKey::declared_generic_const_parameter(owner, ordinal),
            Self::Callable => SynthesizedSymbolKey::callable_parameter(owner, ordinal),
            Self::Predicate => SynthesizedSymbolKey::predicate_parameter(owner, ordinal),
            Self::InferredType => SynthesizedSymbolKey::inferred_implementation_type_parameter(owner, ordinal),
            Self::InferredConst => SynthesizedSymbolKey::inferred_implementation_const_parameter(owner, ordinal),
        }
    }
}

fn signature_children(
    signature: &CatalogDeclarationSignature,
    declared_names: &BTreeMap<SymbolName, &[CatalogGenericParameter]>,
) -> Vec<SignatureChild> {
    let mut children = Vec::new();
    let mut generic_ordinal = 0_u32;

    for parameter in signature.generic_parameters() {
        let kind = match parameter.kind() {
            CatalogGenericParameterKind::Type => SignatureChildKind::GenericType,
            CatalogGenericParameterKind::Const => SignatureChildKind::GenericConst,
        };

        children.push(SignatureChild {
            kind,
            ordinal: SymbolOrdinal::new(generic_ordinal),
            name: SymbolName::try_new(parameter.name()),
        });

        generic_ordinal = generic_ordinal.saturating_add(1);
    }

    children.extend(
        signature
            .callable_parameters()
            .iter()
            .enumerate()
            .map(|(ordinal, name)| SignatureChild {
                kind: SignatureChildKind::Callable,
                ordinal: SymbolOrdinal::new(ordinal as u32),
                name: SymbolName::try_new(name.clone()),
            }),
    );

    children.extend(
        signature
            .predicate_parameters()
            .iter()
            .enumerate()
            .map(|(ordinal, name)| SignatureChild {
                kind: SignatureChildKind::Predicate,
                ordinal: SymbolOrdinal::new(ordinal as u32),
                name: SymbolName::try_new(name.clone()),
            }),
    );

    for candidate in signature.implementation_parameter_candidates() {
        let Some(name) = SymbolName::try_new(candidate.name()) else {
            continue;
        };

        if declared_names.contains_key(&name) {
            continue;
        }

        let declared_kind = candidate.argument_of().and_then(|(declaration, ordinal)| {
            let parameter = declared_names.get(&SymbolName::try_new(declaration)?)?.get(ordinal)?;

            Some(parameter.kind())
        });

        let kind = match declared_kind.unwrap_or(candidate.kind()) {
            CatalogGenericParameterKind::Type => SignatureChildKind::InferredType,
            CatalogGenericParameterKind::Const => SignatureChildKind::InferredConst,
        };

        children.push(SignatureChild {
            kind,
            ordinal: SymbolOrdinal::new(generic_ordinal),
            name: Some(name),
        });

        generic_ordinal = generic_ordinal.saturating_add(1);
    }

    children
}

/// Maps the name of every declaration to its generic parameters.
fn declared_names(catalog_declarations: &[CatalogDeclaration]) -> BTreeMap<SymbolName, &[CatalogGenericParameter]> {
    catalog_declarations
        .iter()
        .filter_map(|CatalogDeclaration { surface, symbol, signature, .. }| {
            Some((
                super::lookup::member_name(surface, symbol.kind())?,
                signature.generic_parameters(),
            ))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use bray_compiler_known::COMPILER_KNOWN_CATALOG;

    use super::signature_children;
    use crate::compiler_known::test_support::declaration_key;
    use crate::{
        CompilerKnownSymbolProvider, FunctionSymbolId, NamedTraitImplementationSymbolId, PredicateSymbolId,
        StructSymbolId, SymbolKind, SymbolProvider,
    };

    /// The heading `ArrayMoveCursor<T, N>(FiniteIterator)` writes a type and a constant alike.
    #[test]
    fn inferred_parameters_take_the_category_that_the_named_declaration_gives_them() {
        let provider = CompilerKnownSymbolProvider::build();

        let Some(implementation) = provider.declaration_symbol::<NamedTraitImplementationSymbolId>(&declaration_key(
            "ArrayMoveCursorFiniteImplementation",
        )) else {
            panic!("the finite implementation of the array cursor should have a symbol");
        };

        let kinds = provider
            .completion_children(implementation.into())
            .iter()
            .map(|child| child.kind())
            .collect::<Vec<_>>();

        assert_eq!(
            kinds,
            [
                SymbolKind::GenericTypeParameter,
                SymbolKind::GenericConstParameter,
                SymbolKind::TraitCallableFulfillment
            ]
        );
    }

    #[test]
    fn generated_signature_children_follow_direct_declaration_lists_only() {
        let provider = CompilerKnownSymbolProvider::build();

        let Some(pointer) = provider.declaration_symbol::<StructSymbolId>(&declaration_key("DataPointer")) else {
            panic!("DataPointer should have a struct symbol");
        };

        let Some(copy) = provider.declaration_symbol::<FunctionSymbolId>(&declaration_key("MemoryCopy")) else {
            panic!("MemoryCopy should have a function symbol");
        };

        let Some(valid_read) = provider.declaration_symbol::<PredicateSymbolId>(&declaration_key("ValidRead")) else {
            panic!("ValidRead should have a predicate symbol");
        };

        let Some(heap_storage) = provider
            .declaration_symbol::<NamedTraitImplementationSymbolId>(&declaration_key("HeapStorageImplementation"))
        else {
            panic!("HeapStorageImplementation should have an implementation symbol");
        };

        let Some(pointer) = provider.symbol(pointer) else {
            panic!("RawPointer symbol should resolve");
        };

        let Some(copy) = provider.symbol(copy) else {
            panic!("MemoryCopy symbol should resolve");
        };

        let Some(valid_read) = provider.symbol(valid_read) else {
            panic!("ValidRead symbol should resolve");
        };

        let Some(heap_storage) = provider.symbol(heap_storage) else {
            panic!("HeapStorageImplementation symbol should resolve");
        };

        assert_eq!(pointer.generic_type_parameters().len(), 1);
        assert_eq!(copy.parameters().len(), 3);
        assert_eq!(valid_read.generic_type_parameters().len(), 1);
        assert_eq!(valid_read.parameters().len(), 2);
        assert_eq!(heap_storage.generic_type_parameters().len(), 1);

        assert_eq!(
            provider
                .completion_children(pointer.id().into())
                .iter()
                .map(|child| child.kind())
                .collect::<Vec<_>>(),
            [SymbolKind::GenericTypeParameter, SymbolKind::StructField]
        );

        let unary = COMPILER_KNOWN_CATALOG
            .compiler_known_declarations()
            .iter()
            .find(|descriptor| descriptor.key().as_str() == "UnaryCallable");

        let Some(unary) = unary else {
            panic!("UnaryCallable descriptor should exist");
        };

        let Some(surface) = COMPILER_KNOWN_CATALOG.declaration_surface(unary.surface()) else {
            panic!("UnaryCallable surface should exist");
        };

        assert_eq!(signature_children(&surface.signature(), &BTreeMap::new()).len(), 1);
    }
}
