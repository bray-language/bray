use bray_diagnostics::DiagnosticName;
use bray_symbols::{
    AnySymbolId, ExternalSymbolIdentity, ExternalSymbolKey, ModulePathKey, NamedTypeSymbolId, PackageIdentity,
    SelfTypeContext, SymbolKey, SymbolKeyData, SymbolName, TypeData,
};
use bray_syntax::SyntaxKind;

use super::ty::available_diagnostic_value;
use crate::{CheckerQueryError, CheckerRequestContext};

/// Returns the path that names a type or a trait, when the declaration has a name to show.
pub fn diagnostic_declaration_path<C>(
    context: &C,
    definition: AnySymbolId,
) -> Result<Option<Vec<DiagnosticName>>, CheckerQueryError<C::UpstreamError>>
where
    C: CheckerRequestContext + ?Sized,
{
    let Some(name) = available_diagnostic_value(context.member_name(definition))? else {
        return Ok(None);
    };

    // A hidden compiler-owned type, such as the cursor of a consuming loop, has no ordinary member name.
    let Some(name) = name.or_else(|| {
        let definition = match definition {
            AnySymbolId::Struct(definition) => NamedTypeSymbolId::Struct(definition),
            AnySymbolId::Union(definition) => NamedTypeSymbolId::Union(definition),
            _ => return None,
        };

        context
            .available_compiler_known_symbols()
            .provider()
            .internal_type_name(definition)
    }) else {
        return Ok(None);
    };

    let Some(Some(key)) = available_diagnostic_value(context.symbol_key(definition))? else {
        return Ok(None);
    };

    Ok(Some(diagnostic_symbol_path(key, name)))
}

/// The path that names a declaration in a message. Constructors and lifecycle members are named after their type.
pub fn declaration_path<C: CheckerRequestContext + ?Sized>(
    context: &C,
    symbol: AnySymbolId,
) -> Result<Vec<DiagnosticName>, CheckerQueryError<C::UpstreamError>> {
    let lifecycle = match symbol {
        AnySymbolId::Constructor(_) => Some(None),
        AnySymbolId::Finalizer(_) | AnySymbolId::TraitFinalizerRequirement(_) => {
            Some(Some(SyntaxKind::FinalizeKeyword))
        }
        AnySymbolId::Destructor(_) | AnySymbolId::TraitDestructorRequirement(_) => {
            Some(Some(SyntaxKind::DestructKeyword))
        }
        AnySymbolId::ScopeEnter(_)
        | AnySymbolId::TraitScopeEnterRequirement(_)
        | AnySymbolId::TraitScopeEnterFulfillment(_) => Some(Some(SyntaxKind::EnterKeyword)),
        AnySymbolId::ScopeExit(_)
        | AnySymbolId::TraitScopeExitRequirement(_)
        | AnySymbolId::TraitScopeExitFulfillment(_) => Some(Some(SyntaxKind::ExitKeyword)),
        _ => None,
    };

    if let Some(keyword) = lifecycle {
        let owner = context
            .enclosing_self_type_context(symbol)?
            .unwrap_or_else(|| panic!("condition lifecycle {symbol:?} retains its source/imported Self context"));

        let owner = match owner {
            SelfTypeContext::Implementation(implementation) => {
                let subject = context.implementation_subject_type(implementation)?;

                assert!(
                    !subject.diagnostics().has_errors(),
                    "checked lifecycle belongs to valid implementation {implementation:?}"
                );

                let subject = context.semantic_values().unborrowed_type(*subject.value());

                let TypeData::Named { definition, .. } = *context.semantic_values().type_data(subject) else {
                    panic!("checked implementation {implementation:?} retains a named subject");
                };

                definition.into_any()
            }
            owner => owner.symbol(),
        };

        let mut path = declaration_path(context, owner)?;

        if let Some(keyword) = keyword {
            path.push(DiagnosticName::keyword(keyword));
        }

        return Ok(path);
    }

    let name = context
        .member_name(symbol)?
        .unwrap_or_else(|| panic!("checked named condition symbol {symbol:?} retains its name"));

    let key = context
        .symbol_key(symbol)?
        .expect("checked named condition symbol retains its key");

    Ok(diagnostic_symbol_path(key, name))
}

fn diagnostic_symbol_path(key: &SymbolKey, name: &SymbolName) -> Vec<DiagnosticName> {
    let package = match key.data() {
        SymbolKeyData::External(key) => Some(key.package_identity()),
        _ => None,
    };

    let mut path = Vec::new();

    match (package, symbol_module_path(key)) {
        (Some(package), Some(module)) => path = imported_module_path(package, module),
        (Some(package), None) => path.push(DiagnosticName::of(&package)),
        (None, module) => path.extend(module.map(DiagnosticName::of)),
    }

    path.push(DiagnosticName::of(name));

    path
}

/// The path that names a module of another package in a message.
pub fn imported_module_path(package: &PackageIdentity, module: &ModulePathKey) -> Vec<DiagnosticName> {
    // The modules of the standard library already begin with the name of their package.
    let package = (!begins_with_package(module, package)).then(|| DiagnosticName::of(package));

    package.into_iter().chain([DiagnosticName::of(module)]).collect()
}

fn begins_with_package(module: &ModulePathKey, package: &PackageIdentity) -> bool {
    let mut segments = module.segments();

    package.as_str().split('.').all(|component| segments.next() == Some(component))
}

fn symbol_module_path(key: &SymbolKey) -> Option<&ModulePathKey> {
    match key.data() {
        SymbolKeyData::Module { path, .. } => Some(path),
        SymbolKeyData::SourceDeclaration { owner, .. } => symbol_module_path(owner),
        SymbolKeyData::Synthesized(key) => symbol_module_path(key.subject()),
        SymbolKeyData::External(key) => external_symbol_module_path(key),
        SymbolKeyData::Root(_) | SymbolKeyData::CompilerKnownDeclaration { .. } => None,
    }
}

fn external_symbol_module_path(key: &ExternalSymbolKey) -> Option<&ModulePathKey> {
    key.ancestors().find_map(|key| match key.identity() {
        ExternalSymbolIdentity::Module(path) => Some(path),
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use bray_symbols::{ExternalSymbolKey, ModulePathKey, PackageIdentity, SymbolKey, SymbolKind, SymbolName};

    use super::diagnostic_symbol_path;

    #[test]
    fn imported_diagnostic_paths_include_the_defining_package() {
        let first = imported_type_path("first.package", &["shared"]);
        let second = imported_type_path("second.package", &["shared"]);

        assert_eq!(first, ["first.package", "shared", "Value"]);
        assert_eq!(second, ["second.package", "shared", "Value"]);
        assert_ne!(first, second);
    }

    #[test]
    fn imported_diagnostic_paths_name_a_package_once() {
        assert_eq!(imported_type_path("std", &["std", "channel"]), ["std.channel", "Value"]);
        assert_eq!(imported_type_path("std", &["standard"]), ["std", "standard", "Value"]);
    }

    fn imported_type_path(package: &str, module: &[&str]) -> Vec<bray_diagnostics::DiagnosticName> {
        let package =
            PackageIdentity::try_new(package).unwrap_or_else(|| panic!("test package identity must be valid"));

        let module =
            ModulePathKey::try_new(module.iter().copied()).unwrap_or_else(|_| panic!("test module path must be valid"));

        let module = ExternalSymbolKey::module(ExternalSymbolKey::package(package), module)
            .unwrap_or_else(|| panic!("test module key must be valid"));

        let name = SymbolName::try_new("Value").unwrap_or_else(|| panic!("test symbol name must be valid"));

        let declaration = ExternalSymbolKey::named(module, SymbolKind::Struct, name)
            .unwrap_or_else(|| panic!("test declaration key must be valid"));

        let name = SymbolName::try_new("Value").unwrap_or_else(|| panic!("test symbol name must be valid"));

        diagnostic_symbol_path(&SymbolKey::external(declaration), &name)
    }
}
