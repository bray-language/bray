use bray_source::SourceSnapshot;
use bray_symbols::{
    AnySymbolId, ImportedSymbolSkeleton, MemberLookupResult, ModuleOwnerId, ModulePathKey, ModuleSymbol,
    ModuleSymbolId, SymbolGraph,
};
use bray_syntax::{PathSyntax, SourceSyntaxNode, SyntaxToken};

use super::super::binding::{NameLookupResult, combine_name_lookups, lookup_surface_name};
use super::super::category::ResolvedName;
use super::super::diagnostic::NameReference;
use super::core::NameAccess;
use crate::ImportedPathRoot;

pub(crate) struct PathLookup {
    pub(crate) result: NameLookupResult<ResolvedName>,
    pub(crate) reference: Option<NameReference>,
}

pub(crate) fn lookup_surface_name_with_imports(
    symbols: &SymbolGraph,
    imported_symbols: Option<&ImportedSymbolSkeleton>,
    owner: AnySymbolId,
    name: &str,
    access: NameAccess,
) -> NameLookupResult<ResolvedName> {
    if symbols.symbol_key(owner).is_some() {
        return lookup_surface_name(symbols, owner, name, access);
    }

    imported_symbols.map_or(MemberLookupResult::NotFound, |symbols| {
        symbols
            .lookup_with_access(owner, name, |member, visibility| {
                access.allows(visibility, bray_symbols::SymbolOrigin::Imported)
                    && super::super::access::can_access_symbol(None, Some(symbols), member, access)
            })
            .map(ResolvedName::Surface, ResolvedName::Surface)
    })
}

type ModulePrefixLookup = (ModuleSymbolId, usize, NameLookupResult<ResolvedName>);
type PathPrefixLookup = (NameLookupResult<ResolvedName>, usize);

pub(super) fn imported_path_prefix(
    root: ImportedPathRoot<'_>,
    references: &[NameReference],
    access: NameAccess,
) -> PathPrefixLookup {
    let access = root.name_access(access);
    let remaining = &references[root.consumed_components()..];

    if let Some((_, length, lookup)) =
        next_imported_module_prefix(root.symbols(), root.package(), None, remaining, access)
    {
        return (lookup, root.consumed_components() + length);
    }

    if let Some(package) = root.symbols().package(root.package())
        && let Ok(path) = ModulePathKey::try_new(package.identity().as_str().split('.'))
        && let Some(module) = root.symbols().module_by_path(root.package(), &path)
    {
        let lookup = module_name_lookup(module, access, None, Some(root.symbols()));

        // A path that ends here can name the package, even if the package keeps the module of that name to itself.
        if !remaining.is_empty() || matches!(lookup, MemberLookupResult::Found(_)) {
            return (lookup, root.consumed_components());
        }
    }

    (
        MemberLookupResult::Found(ResolvedName::Surface(root.package().into())),
        root.consumed_components(),
    )
}

pub(super) fn next_module_prefix(
    symbols: &SymbolGraph,
    owner: ModuleOwnerId,
    parent: Option<&ModulePathKey>,
    references: &[NameReference],
    access: NameAccess,
) -> Option<ModulePrefixLookup> {
    let mut malformed = None;
    let mut inaccessible = None;

    // Undeclared prefixes are routes rather than symbols. Prefer the shortest usable declared
    // module, then retain the shortest malformed or inaccessible route when none is usable.
    for length in 1..=references.len() {
        let parent_segments = parent.into_iter().flat_map(ModulePathKey::segments);
        let child_segments = references[..length].iter().map(NameReference::text);
        let path = ModulePathKey::try_new(parent_segments.chain(child_segments)).ok()?;

        let Some(module) = symbols.module_by_path(owner, &path) else {
            continue;
        };

        let lookup = module_name_lookup(module, access, Some(symbols), None);

        match &lookup {
            MemberLookupResult::Found(_) => return Some((module.id(), length, lookup)),
            MemberLookupResult::Malformed(_) if malformed.is_none() => {
                malformed = Some((module.id(), length, lookup));
            }
            MemberLookupResult::Inaccessible(_) if inaccessible.is_none() => {
                inaccessible = Some((module.id(), length, lookup));
            }
            MemberLookupResult::NotFound
            | MemberLookupResult::UndeclaredDependency
            | MemberLookupResult::WrongKind(_)
            | MemberLookupResult::Ambiguous(_)
            | MemberLookupResult::Malformed(_)
            | MemberLookupResult::Inaccessible(_) => {}
        }
    }

    malformed.or(inaccessible)
}

pub(super) fn source_module_prefix(
    symbols: &SymbolGraph,
    owner: ModuleOwnerId,
    parent: Option<&ModulePathKey>,
    reference: &NameReference,
    access: NameAccess,
) -> NameLookupResult<ResolvedName> {
    next_module_prefix(symbols, owner, parent, std::slice::from_ref(reference), access)
        .map_or(MemberLookupResult::NotFound, |(_, _, lookup)| lookup)
}

pub(super) fn next_imported_module_prefix(
    symbols: &ImportedSymbolSkeleton,
    package: bray_symbols::PackageSymbolId,
    parent: Option<&ModulePathKey>,
    references: &[NameReference],
    access: NameAccess,
) -> Option<ModulePrefixLookup> {
    for length in 1..=references.len() {
        let parent_segments = parent.into_iter().flat_map(ModulePathKey::segments);
        let child_segments = references[..length].iter().map(NameReference::text);
        let path = ModulePathKey::try_new(parent_segments.chain(child_segments)).ok()?;

        let module = symbols.module_by_path(package, &path).or_else(|| {
            if parent.is_some() {
                return None;
            }

            let package = symbols.package(package).expect("imported module prefix has a selected package");

            // A package identity with an empty dot-separated part names no module.
            let qualified =
                ModulePathKey::try_new(package.identity().as_str().split('.').chain(path.segments())).ok()?;

            symbols.module_by_path(package.id(), &qualified)
        });

        let Some(module) = module else {
            continue;
        };

        let lookup = module_name_lookup(module, access, None, Some(symbols));

        return Some((module.id(), length, lookup));
    }

    None
}

/// Returns the path below which the compiler provides further declarations and modules of a package or a module.
///
/// The modules that the compiler provides continue the modules with the same names in packages. So `core.memory` belongs
/// to the package `core`, although no source declares it.
pub(super) fn compiler_known_continuation(
    symbols: &SymbolGraph,
    imported_symbols: Option<&ImportedSymbolSkeleton>,
    owner: AnySymbolId,
) -> Option<ModulePathKey> {
    let (package, path) = match owner {
        AnySymbolId::Package(package) => (package, None),
        AnySymbolId::Module(module) => {
            if let Some(module) = symbols.module(module) {
                let is_package_module = matches!(module.owner(), ModuleOwnerId::Package(_));

                // A module path shares its segments.
                return is_package_module.then(|| module.path().clone());
            }

            let module = imported_symbols?.module(module)?;

            let ModuleOwnerId::Package(package) = module.owner() else {
                return None;
            };

            (package, Some(module.path()))
        }
        _ => return None,
    };

    let package = imported_symbols?.package(package)?.identity().as_str().split('.');

    let Some(path) = path else {
        return ModulePathKey::try_new(package).ok();
    };

    if path.segments().take(package.clone().count()).eq(package.clone()) {
        // A module path shares its segments.
        return Some(path.clone());
    }

    // A package identity with an empty dot-separated part names no module.
    ModulePathKey::try_new(package.chain(path.segments())).ok()
}

/// Returns the module that the compiler provides under the name of a module of a package.
pub(super) fn compiler_known_module(symbols: &SymbolGraph, path: &ModulePathKey) -> Option<ModuleSymbolId> {
    symbols
        .module_by_path(ModuleOwnerId::from(symbols.compiler_known_environment().id()), path)
        .map(ModuleSymbol::id)
}

/// Finds the module that the compiler provides and that `references` start with, below `parent`.
pub(super) fn next_compiler_known_prefix(
    symbols: &SymbolGraph,
    parent: Option<&ModulePathKey>,
    references: &[NameReference],
    access: NameAccess,
) -> Option<ModulePrefixLookup> {
    let environment = ModuleOwnerId::from(symbols.compiler_known_environment().id());

    next_module_prefix(symbols, environment, parent, references, access)
}

/// Returns whether a name leads to a module that the compiler provides.
pub(super) fn is_compiler_known_module(symbols: &SymbolGraph, lookup: &NameLookupResult<ResolvedName>) -> bool {
    let MemberLookupResult::Found(ResolvedName::Surface(AnySymbolId::Module(module))) = lookup else {
        return false;
    };

    symbols
        .module(*module)
        .is_some_and(|module| matches!(module.owner(), ModuleOwnerId::CompilerKnownEnvironment(_)))
}

/// Combines what a name is among declarations with the module of a package that it names.
///
/// The module of the package replaces one that the compiler provides under the same name, because it continues that one.
pub(super) fn combine_with_module(
    symbols: &SymbolGraph,
    ordinary: NameLookupResult<ResolvedName>,
    module: NameLookupResult<ResolvedName>,
) -> NameLookupResult<ResolvedName> {
    if !matches!(module, MemberLookupResult::NotFound) && is_compiler_known_module(symbols, &ordinary) {
        return module;
    }

    combine_name_lookups(ordinary, module)
}

pub(super) fn module_prefix_as_path_prefix((_, length, lookup): ModulePrefixLookup) -> PathPrefixLookup {
    (lookup, length)
}

pub(super) fn combine_path_prefixes(
    prefixes: impl IntoIterator<Item = PathPrefixLookup>,
) -> (NameLookupResult<ResolvedName>, usize) {
    let mut result = MemberLookupResult::NotFound;
    let mut selected = None;

    for (lookup, length) in prefixes {
        let candidate = match &lookup {
            MemberLookupResult::Found(candidate) => Some(*candidate),
            MemberLookupResult::NotFound
            | MemberLookupResult::UndeclaredDependency
            | MemberLookupResult::WrongKind(_)
            | MemberLookupResult::Ambiguous(_)
            | MemberLookupResult::Inaccessible(_)
            | MemberLookupResult::Malformed(_) => None,
        };

        result = combine_name_lookups(result, lookup);

        selected = match (&result, candidate) {
            (MemberLookupResult::Found(found), Some(candidate)) if *found == candidate => Some((candidate, length)),
            (MemberLookupResult::Found(found), _) => selected.filter(|(selected, _)| selected == found),
            _ => None,
        };
    }

    let consumed = selected.map_or(1, |(_, length)| length);

    (result, consumed)
}

pub(super) fn path_lookup(
    result: NameLookupResult<ResolvedName>,
    references: Vec<NameReference>,
    reference_index: usize,
) -> PathLookup {
    let reference = if matches!(result, MemberLookupResult::UndeclaredDependency) {
        NameReference::joined(&references)
    } else {
        references.into_iter().nth(reference_index)
    };

    PathLookup { result, reference }
}

fn module_name_lookup(
    module: &ModuleSymbol,
    access: NameAccess,
    source: Option<&SymbolGraph>,
    imported: Option<&ImportedSymbolSkeleton>,
) -> NameLookupResult<ResolvedName> {
    let candidate = ResolvedName::Surface(module.id().into());

    if !super::super::access::can_access_symbol(source, imported, module.id().into(), access) {
        MemberLookupResult::Inaccessible(vec![candidate].into_boxed_slice())
    } else if module.is_recovered() {
        MemberLookupResult::Malformed(vec![candidate].into_boxed_slice())
    } else {
        MemberLookupResult::Found(candidate)
    }
}

pub(crate) fn path_references(path: &PathSyntax) -> Option<Vec<NameReference>> {
    if path.is_recovered() {
        return None;
    }

    path.identifier_tokens()
        .map(|token| token_reference(path.source(), token))
        .collect()
}

pub(crate) fn token_reference(source: &SourceSnapshot, token: SyntaxToken) -> Option<NameReference> {
    if token.is_missing() {
        return None;
    }

    (!token.text().is_empty()).then(|| NameReference::new(source, token.range()))
}
