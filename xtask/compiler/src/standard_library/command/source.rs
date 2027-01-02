use std::path::{Path, PathBuf};

use bray_compilation::{
    CompilationOptions, CompilationRequest, DependencyInterfaceInput, SelectedTarget, WorkerBudget,
};
use bray_package_interface::{
    InterfaceLanguageRevision, InterfaceProductIdentity, InterfaceProductKind, PackageInterfaceIdentity,
};
use bray_project::{ProjectGraph, ProjectProduct};
use bray_standard_library::{
    PUBLIC_STANDARD_LIBRARY_PRODUCT_IDENTITY, PUBLIC_STANDARD_LIBRARY_SURFACE_IDENTITY, TOOLCHAIN_LIBRARY_PACKAGES,
};
use bray_symbols::{NativeLinkRequirement, PackageIdentity, PackageVersion, ProductIdentity, ProductKind};
use bray_tooling::source_inputs_from_file_arguments;

use super::BuildError;

/// One package that the toolchain gives to every program.
pub(super) struct LibraryPackage<'graph> {
    pub(super) product: &'graph ProjectProduct,
    pub(super) version: &'graph PackageVersion,
    pub(super) sources: Vec<PathBuf>,
    /// The directory from which panics name the source files.
    pub(super) source_root: PathBuf,
}

/// Returns the packages of the standard library. A package follows the packages that it uses.
pub(super) fn library_packages<'graph>(
    graph: &'graph ProjectGraph,
    workspace: &Path,
) -> Result<Vec<LibraryPackage<'graph>>, BuildError> {
    TOOLCHAIN_LIBRARY_PACKAGES
        .into_iter()
        .map(|identity| {
            let identity = PackageIdentity::try_new(identity).ok_or(BuildError::InvalidIdentity)?;
            let package = graph.package(&identity).ok_or(BuildError::MissingProduct)?;

            let product = package
                .products()
                .iter()
                .find(|product| product.identity().name() == PUBLIC_STANDARD_LIBRARY_PRODUCT_IDENTITY)
                .ok_or(BuildError::MissingProduct)?;

            Ok(LibraryPackage {
                product,
                version: package.version(),
                sources: product.sources().iter().map(|source| source.beneath(workspace)).collect(),
                source_root: workspace.to_path_buf(),
            })
        })
        .collect()
}

pub(super) fn request(
    package: &LibraryPackage<'_>,
    dependencies: &[DependencyInterfaceInput],
    selected: &SelectedTarget,
    worker_budget: WorkerBudget,
    native_links: Vec<NativeLinkRequirement>,
) -> Result<CompilationRequest, BuildError> {
    let product = package.product;

    let sources = source_inputs_from_file_arguments(package.sources.iter().cloned())
        .map_err(|error| BuildError::Source(format!("{error:?}")))?;

    let options = CompilationOptions::new(worker_budget, ProductKind::Library, selected.clone())
        .with_native_link_inputs(native_links)
        .with_source_root(package.source_root.as_path());

    Ok(
        CompilationRequest::with_options(product.identity().package().clone(), sources, options)
            .with_standard_library_source_authority()
            .with_platform_services(product.platform_services().iter().cloned())
            .with_dependency_interfaces(dependencies.iter().cloned())
            .with_package_interface_export(interface_export_request(product.identity(), package.version)?),
    )
}

fn interface_export_request(
    product: &ProductIdentity,
    version: &PackageVersion,
) -> Result<bray_compilation::PackageInterfaceExportRequest, BuildError> {
    let product_identity = InterfaceProductIdentity::try_new(PUBLIC_STANDARD_LIBRARY_PRODUCT_IDENTITY)
        .ok_or(BuildError::InvalidIdentity)?;

    // The interface shares the immutable Arc-backed package version from the project graph.
    let identity = PackageInterfaceIdentity::try_new(
        product.package().clone(),
        version.clone(),
        product_identity,
        InterfaceProductKind::Library,
        PUBLIC_STANDARD_LIBRARY_SURFACE_IDENTITY,
    )
    .ok_or(BuildError::InvalidIdentity)?;

    Ok(bray_compilation::PackageInterfaceExportRequest::new(
        identity,
        InterfaceLanguageRevision::new(0),
    ))
}
