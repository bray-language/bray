use std::sync::LazyLock;

use bray_compiler_known::{
    COMPILER_KNOWN_CATALOG, RecognizedStandardLibraryDeclarationDescriptor, RecognizedStandardLibraryDeclarationKey,
    RecognizedStandardLibraryDeclarationOwner, RecognizedStandardLibraryScopeId,
};
use bray_symbols::{
    AnySymbolId, MemberLookupResult, ModuleOwnerId, ModulePathKey, PackageSymbolId,
    RecognizedStandardLibraryDeclarations, SymbolGraph, SymbolKey,
};

use bray_binder::BindingQueryContext;
use bray_checker::ImplementationHookResolution;

use super::Compilation;
use super::binder::{CompilationBindingContext, binding_query_error};
use crate::fact::{CancellationToken, FactQueryError};

type RecognizedDeclaration = LazyLock<&'static RecognizedStandardLibraryDeclarationDescriptor>;

/// The type that owns the storage of a growing sequence.
pub(super) static RAW_BUFFER: RecognizedDeclaration = LazyLock::new(|| catalog_declaration("StandardRawBuffer"));

/// The type that owns storage whose slots may each hold a value.
static SLOT_BUFFER: RecognizedDeclaration = LazyLock::new(|| catalog_declaration("StandardSlotBuffer"));

fn catalog_declaration(key: &str) -> &'static RecognizedStandardLibraryDeclarationDescriptor {
    let key = RecognizedStandardLibraryDeclarationKey::try_new(key).expect("recognized declaration key is valid");

    COMPILER_KNOWN_CATALOG
        .recognized_standard_library_declaration_by_key(&key)
        .expect("recognized declaration is present")
}

/// Imported standard-library declarations recognized for every target and for the selected one.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(in crate::compilation) struct ImportedStandardLibraryRecognition {
    pub(in crate::compilation) all: RecognizedStandardLibraryDeclarations,
    pub(in crate::compilation) available: RecognizedStandardLibraryDeclarations,
}

impl ImportedStandardLibraryRecognition {
    /// Returns the implementation hook of a recognized declaration and whether the selected target
    /// provides that declaration.
    pub(in crate::compilation) fn implementation_hook(
        &self,
        symbol: AnySymbolId,
    ) -> Option<ImplementationHookResolution> {
        let descriptor =
            COMPILER_KNOWN_CATALOG.recognized_standard_library_declaration(self.all.descriptor(symbol)?)?;

        Some(ImplementationHookResolution::new(
            descriptor.implementation_hook()?,
            self.available.descriptor(symbol).is_some(),
        ))
    }

    /// Returns the recognized callable that implements a hook, when the selected target provides it.
    pub(in crate::compilation) fn callable(
        &self,
        hook: bray_compiler_known::ImplementationHook,
    ) -> Option<bray_symbols::CallableSymbolId> {
        let descriptor = COMPILER_KNOWN_CATALOG
            .recognized_standard_library_declarations()
            .iter()
            .find(|descriptor| descriptor.implementation_hook() == Some(hook))?;

        self.available
            .declaration_symbol(descriptor.key())
            .and_then(bray_symbols::CallableSymbolId::try_from_any)
    }
}

impl Compilation {
    pub(in crate::compilation) fn raw_buffer_element(
        &self,
        definition: bray_symbols::NamedTypeSymbolId,
        substitution: bray_symbols::GenericSubstitutionId,
        cancellation: &CancellationToken,
    ) -> Result<Option<bray_symbols::TypeId>, FactQueryError> {
        let arguments = self.semantic_value_store()?.generic_substitution_data(substitution);

        // A buffer has one type argument. That rules out most types without a look at where they are declared.
        let [binding] = arguments.bindings() else {
            return Ok(None);
        };

        let bray_symbols::GenericArgument::Type(element) = binding.argument() else {
            return Ok(None);
        };

        let context = self.binding_context(cancellation)?;

        Ok(recognized_declaration(&context, definition.into_any(), &RAW_BUFFER)?.then_some(element))
    }

    pub(in crate::compilation) fn is_slot_buffer(
        &self,
        definition: bray_symbols::NamedTypeSymbolId,
        cancellation: &CancellationToken,
    ) -> Result<bool, FactQueryError> {
        let context = self.binding_context(cancellation)?;

        recognized_declaration(&context, definition.into_any(), &SLOT_BUFFER)
    }
}

impl Compilation {
    /// Returns whether this compilation compiles a package that the toolchain gives to every program.
    pub(in crate::compilation) fn is_standard_library_source(&self) -> bool {
        self.package_source_authority().is_standard_library()
            && bray_standard_library::is_toolchain_library_package(self.package_identity())
    }

    /// Returns whether the sources of this compilation have a recognized declaration.
    pub(in crate::compilation) fn declares_recognized(
        &self,
        declaration: &RecognizedStandardLibraryDeclarationDescriptor,
    ) -> bool {
        self.is_standard_library_source()
            && COMPILER_KNOWN_CATALOG.recognized_standard_library_package(declaration)
                == self.package_identity().as_str()
    }

    /// Returns a declaration of the standard library that the selected target provides, or `None` without the library.
    pub(in crate::compilation) fn standard_library_declaration(
        &self,
        key: &RecognizedStandardLibraryDeclarationKey,
        cancellation: &CancellationToken,
    ) -> Result<Option<AnySymbolId>, FactQueryError> {
        let declaration = COMPILER_KNOWN_CATALOG.recognized_standard_library_declaration_by_key(key);

        if declaration.is_some_and(|declaration| self.declares_recognized(declaration)) {
            return self.source_standard_library_declaration(key);
        }

        Ok(self
            .imported_standard_library_recognition(cancellation)?
            .and_then(|recognition| recognition.available.declaration_symbol(key)))
    }

    pub(in crate::compilation) fn source_standard_library_declaration(
        &self,
        key: &RecognizedStandardLibraryDeclarationKey,
    ) -> Result<Option<AnySymbolId>, FactQueryError> {
        let descriptor = COMPILER_KNOWN_CATALOG.recognized_standard_library_declaration_by_key(key);

        let Some((scope, name)) = descriptor.and_then(|descriptor| match descriptor.owner() {
            RecognizedStandardLibraryDeclarationOwner::Scope(scope) => Some((scope, descriptor.identity().name()?)),
            RecognizedStandardLibraryDeclarationOwner::Declaration(_) => None,
        }) else {
            return Ok(None);
        };

        let graph = self.symbol_graph()?;

        let package = graph
            .packages()
            .iter()
            .find(|package| package.identity() == self.package_identity());

        let member = package
            .and_then(|package| source_standard_library_scope_owner(graph, package.id(), scope))
            .map(|owner| graph.lookup_member(owner, name));

        match member {
            Some(MemberLookupResult::Found(symbol)) => Ok(Some(symbol)),
            _ => Ok(None),
        }
    }
}

/// Returns whether a symbol is one recognized declaration of the standard library.
pub(super) fn recognized_declaration(
    context: &CompilationBindingContext<'_>,
    symbol: AnySymbolId,
    descriptor: &RecognizedStandardLibraryDeclarationDescriptor,
) -> Result<bool, FactQueryError> {
    let Some(symbol_key) = context.symbol_key(symbol).map_err(binding_query_error)? else {
        return Ok(false);
    };

    Ok(match symbol_key.data() {
        bray_symbols::SymbolKeyData::SourceDeclaration { owner, .. } => {
            context.compilation().package_source_authority().is_standard_library()
                && context
                    .member_name(symbol)
                    .map_err(binding_query_error)?
                    .map(bray_symbols::SymbolName::as_str)
                    == descriptor.identity().name()
                && is_recognized_scope(owner, descriptor)
        }
        bray_symbols::SymbolKeyData::External(key) => {
            if !bray_standard_library::is_toolchain_library_package(key.package_identity()) {
                return Ok(false);
            }

            context
                .compilation()
                .imported_standard_library_recognition(context.cancellation())?
                .and_then(|recognition| recognition.available.descriptor(symbol))
                == Some(descriptor.id())
        }
        _ => false,
    })
}

/// Returns whether a source module is the scope in which the standard library declares a recognized declaration.
fn is_recognized_scope(owner: &SymbolKey, descriptor: &RecognizedStandardLibraryDeclarationDescriptor) -> bool {
    let RecognizedStandardLibraryDeclarationOwner::Scope(scope) = descriptor.owner() else {
        unreachable!("recognized declaration belongs directly to its standard-library scope");
    };

    let path = COMPILER_KNOWN_CATALOG
        .recognized_standard_library_scope(scope)
        .expect("recognized owner has a scope")
        .path();

    matches!(
        owner.data(),
        bray_symbols::SymbolKeyData::Module { owner: bray_symbols::SymbolRootKey::Package(package), path: module }
            if package.as_str() == COMPILER_KNOWN_CATALOG.recognized_standard_library_package(descriptor)
                && module.segments().eq(path.segments())
    )
}

pub(super) fn source_standard_library_scope_owner(
    symbols: &SymbolGraph,
    package: PackageSymbolId,
    scope: RecognizedStandardLibraryScopeId,
) -> Option<AnySymbolId> {
    let scope = COMPILER_KNOWN_CATALOG.recognized_standard_library_scope(scope)?;

    // Catalog paths hold one or more catalog identifiers.
    let path = ModulePathKey::try_new(scope.path().segments())
        .unwrap_or_else(|error| panic!("recognized standard-library scope path: {error:?}"));

    let module = symbols.module_by_path(ModuleOwnerId::from(package), &path)?;

    Some(module.id().into())
}
