//! Checks the recognized trait implementations against the source of the standard library.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use bray_compiler_known::{
    COMPILER_KNOWN_CATALOG, CatalogDeclarationKind, RecognizedStandardLibraryDeclarationOwner, RepresentationRole,
};
use bray_testing::{test_source_at, test_source_store};

#[test]
fn every_implementation_for_a_scalar_type_is_recognized() {
    let recognized = recognized_implementations();

    let types = RepresentationRole::ALL
        .iter()
        .filter_map(|role| match role {
            RepresentationRole::String => Some("string".to_owned()),
            role => role.as_str().strip_prefix("Scalar").map(str::to_ascii_lowercase),
        })
        .collect::<BTreeSet<_>>();

    let mut declared = BTreeSet::new();
    let mut unnamed = Vec::new();
    let mut unrecognized = Vec::new();

    for path in library_source_files() {
        let text = std::fs::read_to_string(&path).expect("a source file of the standard library is readable");
        let sources = test_source_store([&text]);
        let parsed = bray_parser::parse_source_unit(test_source_at(&sources, 0));
        let unit = parsed.source_unit();

        let text_of = |range| {
            test_source_at(&sources, 0)
                .text_slice(range)
                .expect("the range of a node is in its source")
        };

        let module = unit
            .source_unit_module_declaration()
            .map(|module| text_of(module.module_path().range()).to_owned())
            .unwrap_or_else(|| panic!("{} starts with a module declaration", path.display()));

        for implementation in unit.unnamed_trait_implementation_declarations() {
            let subject = text_of(implementation.implementation_subject().range());

            if types.contains(subject) {
                unnamed.push(format!("{module}: {subject}"));
            }
        }

        for implementation in unit.named_trait_implementation_declarations() {
            let name = format!("{module}.{}", implementation.identifier_token().text());

            if types.contains(text_of(implementation.implementation_subject().range())) && !recognized.contains(&name) {
                unrecognized.push(name.clone());
            }

            declared.insert(name);
        }
    }

    assert!(
        unnamed.is_empty(),
        "name these implementations and add them to the catalog: {unnamed:?}"
    );

    assert!(
        unrecognized.is_empty(),
        "add these implementations to the catalog: {unrecognized:?}"
    );

    let missing = recognized.difference(&declared).collect::<Vec<_>>();

    assert!(missing.is_empty(), "the standard library doesn't declare {missing:?}");
}

/// Returns the full names of the recognized trait implementations.
fn recognized_implementations() -> BTreeSet<String> {
    COMPILER_KNOWN_CATALOG
        .recognized_standard_library_declarations()
        .iter()
        .filter(|declaration| declaration.kind() == CatalogDeclarationKind::NamedTraitImplementation)
        .map(|declaration| {
            let RecognizedStandardLibraryDeclarationOwner::Scope(scope) = declaration.owner() else {
                panic!("{:?} belongs to a module", declaration.key());
            };

            let scope = COMPILER_KNOWN_CATALOG
                .recognized_standard_library_scope(scope)
                .expect("the scope of a declaration is in the catalog");

            let module = scope.path().segments().collect::<Vec<_>>().join(".");
            let name = declaration.identity().name().expect("a named implementation has a name");

            format!("{module}.{name}")
        })
        .collect()
}

/// Returns the source files of the packages `core` and `std`.
fn library_source_files() -> Vec<PathBuf> {
    let library = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../standard-library");

    ["core/src", "std/src"]
        .map(|package| source_files(&library.join(package)))
        .concat()
}

fn source_files(directory: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();

    for entry in std::fs::read_dir(directory).expect("the source of the standard library is readable") {
        let path = entry.expect("an entry of a directory is readable").path();

        if path.is_dir() {
            files.extend(source_files(&path));
        } else if path.extension().is_some_and(|extension| extension == "bray") {
            files.push(path);
        }
    }

    files
}
