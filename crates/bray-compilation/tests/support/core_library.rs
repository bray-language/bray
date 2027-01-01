//! The package `core` as an input of the packages that tests check, shared by the integration tests and the library's
//! unit tests.
//!
//! The library includes this file from its test support, so it names compiler items through `bray_compilation` and uses
//! only the public compiler API.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use bray_base::NonEmptySharedStr;
use bray_compilation::{
    Compilation, CompilationOptions, CompilationRequest, DependencyInterfaceInput, PackageInterfaceExportRequest,
    SelectedTarget, WorkerBudget,
};
use bray_package_interface::{
    InterfaceLanguageRevision, InterfaceProductIdentity, InterfaceProductKind, PackageImplementationArtifact,
    PackageInterfaceIdentity, encode_package_interface,
};
use bray_source::SourceInput;
use bray_symbols::{NativeLinkKind, NativeLinkRequirement, PackageIdentity, PackageVersion, ProductKind};

use crate::test_support::source_input;

/// Loads all Bray sources beneath the selected production roots in stable path order.
pub(crate) fn production_source_inputs(roots: &[&str], caller: &str) -> Vec<SourceInput> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut pending = roots.iter().map(|path| root.join(path)).collect::<Vec<_>>();
    let mut paths = Vec::new();

    while let Some(path) = pending.pop() {
        let metadata = path.metadata().expect("production source path exists");

        if metadata.is_dir() {
            pending.extend(
                std::fs::read_dir(path)
                    .expect("production source directory is readable")
                    .map(|entry| entry.expect("production source entry is readable").path()),
            );
        } else if path.extension().is_some_and(|extension| extension == "bray") {
            paths.push(path);
        }
    }

    paths.sort();

    let mut sources: Vec<_> = paths
        .iter()
        .enumerate()
        .map(|(index, path)| {
            source_input(
                &std::fs::read_to_string(path).expect("production source is readable"),
                u32::try_from(index).expect("source count fits"),
            )
        })
        .collect();

    sources.push(source_input(caller, u32::try_from(paths.len()).expect("source count fits")));

    sources
}

/// Loads the package `core` together with one more source.
pub(crate) fn core_library_compilation(target: &SelectedTarget, caller: &str) -> Compilation {
    Compilation::load(core_library_request(target, caller))
}

/// Requests the package `core` together with one more source.
pub(crate) fn core_library_request(target: &SelectedTarget, caller: &str) -> CompilationRequest {
    let identity = PackageInterfaceIdentity::try_new(
        PackageIdentity::try_new("core").expect("the identity of a library package is valid"),
        PackageVersion::try_new("0.0.0").expect("the version of the package is valid"),
        InterfaceProductIdentity::try_new("library").expect("the product identity is valid"),
        InterfaceProductKind::Library,
        "public",
    )
    .expect("the interface identity is valid");

    let options = CompilationOptions::new(
        WorkerBudget::serial(),
        ProductKind::Library,
        // The options own the target.
        target.clone(),
    )
    .with_native_link_inputs(["c", "ucrt"].map(|name| {
        NativeLinkRequirement::new(
            NonEmptySharedStr::try_new(name).expect("the name of the library is valid"),
            NativeLinkKind::System,
        )
    }));

    CompilationRequest::with_options(
        // The interface identity owns the package too.
        identity.package().clone(),
        production_source_inputs(&["standard-library/core/src"], caller),
        options,
    )
    .with_standard_library_source_authority()
    .with_package_interface_export(PackageInterfaceExportRequest::new(identity, InterfaceLanguageRevision::new(0)))
}

/// Returns a library as an input of the packages that use it, without native code.
pub(crate) fn exported_dependency(library: &Compilation) -> DependencyInterfaceInput {
    let diagnostics = library.check_diagnostics();

    assert!(!diagnostics.has_errors(), "{diagnostics:#?}");

    let bundle = library
        .package_interface_export_bundle()
        .and_then(|bundle| bundle.as_ref().ok())
        .expect("the library must export its interface");

    let interface = encode_package_interface(bundle).expect("the interface of the library must encode");

    let implementation = PackageImplementationArtifact::try_from_export_bundle(&interface, bundle)
        .expect("the implementation of the library must encode");

    let package = interface.identity().package();

    DependencyInterfaceInput::new(
        // The input owns its identities.
        package.clone(),
        interface.identity().product().clone(),
        format!("{}.brayi", package.as_str()),
        interface.shared_bytes(),
        InterfaceLanguageRevision::new(0),
    )
    .with_implementation_artifact(format!("{}.brayimpl", package.as_str()), Arc::new(implementation))
}

/// Returns the package `core` as an input of the packages that use it.
pub(crate) fn core_library_dependency(target: &SelectedTarget) -> DependencyInterfaceInput {
    static DEPENDENCIES: OnceLock<Mutex<HashMap<SelectedTarget, DependencyInterfaceInput>>> = OnceLock::new();

    let mut dependencies = DEPENDENCIES
        .get_or_init(Mutex::default)
        .lock()
        .expect("no test may fail while it loads the package `core`");

    dependencies
        // The cache owns the target.
        .entry(target.clone())
        .or_insert_with(|| {
            let compilation = core_library_compilation(target, "module core;");

            exported_dependency(&compilation)
        })
        // Every user owns its input.
        .clone()
}
