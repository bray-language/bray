use std::collections::BTreeSet;
use std::path::Path;

use bray_compilation::{CompilationOptions, CompilationRequest, PackageSourceAuthority};
use bray_diagnostics::DiagnosticBag;
use bray_project::{ProjectGraph, ProjectProduct, load_project_graph_for};
use bray_runtime_interface::PlatformServiceBinding;
use bray_source::SourceInput;
use bray_standard_library::{
    PUBLIC_STANDARD_LIBRARY_PRODUCT_IDENTITY, StandardLibraryRoot, is_toolchain_library_package,
};
use bray_symbols::{PackageIdentity, ProductIdentity};
use bray_target::{BuildTarget, NativeTarget};

use crate::CommandLineText;

/// The inputs apart from sources that decide how one product compiles.
///
/// `bray check` selects them from the project and passes them to `brayc`, and the language server selects them the
/// same way. Both build a product's compilation request from them, so they report the same diagnostics.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProductCompilationInputs {
    source_package: PackageIdentity,
    source_authority: PackageSourceAuthority,
    refused_trusted_package: Option<PackageIdentity>,
    standard_library_root: Option<StandardLibraryRoot>,
    platform_services: Vec<PlatformServiceBinding>,
}

impl ProductCompilationInputs {
    /// Creates inputs from values that a command boundary has already selected.
    ///
    /// `refused_trusted_package` is the package of the sources when the build accepts no trusted code from it.
    pub const fn new(
        source_package: PackageIdentity,
        source_authority: PackageSourceAuthority,
        refused_trusted_package: Option<PackageIdentity>,
        standard_library_root: Option<StandardLibraryRoot>,
        platform_services: Vec<PlatformServiceBinding>,
    ) -> Self {
        Self {
            source_package,
            source_authority,
            refused_trusted_package,
            standard_library_root,
            platform_services,
        }
    }

    /// Selects the inputs for checking `product` of `graph` with the toolchain's standard library bundle.
    ///
    /// A product of the standard library workspace compiles the standard library from source, so it gets no bundle.
    /// The public standard library product never consumes the bundle.
    pub fn for_project_product(
        graph: &ProjectGraph,
        product: &ProjectProduct,
        standard_library_root: Option<&StandardLibraryRoot>,
    ) -> Self {
        let source_authority = graph.source_authority();

        let standard_library_root = standard_library_root
            .filter(|_| !source_authority.is_standard_library() && !is_toolchain_library_product(product.identity()))
            .cloned();

        let package = product.identity().package();

        let refused_trusted_package = (!accepts_trusted_code(graph, package)).then(|| package.clone());

        Self {
            source_package: source_package(product),
            source_authority,
            refused_trusted_package,
            standard_library_root,
            platform_services: product.platform_services().to_vec(),
        }
    }

    /// Returns the package identity that the product's sources declare.
    pub const fn source_package(&self) -> &PackageIdentity {
        &self.source_package
    }

    /// Returns which package identities the product's sources may declare.
    pub const fn source_authority(&self) -> PackageSourceAuthority {
        self.source_authority
    }

    /// Returns whether the build accepts trusted code from the product's package.
    pub const fn accepts_trusted_code(&self) -> bool {
        self.refused_trusted_package.is_none()
    }

    /// Returns the standard library bundle the product compiles against.
    pub const fn standard_library_root(&self) -> Option<&StandardLibraryRoot> {
        self.standard_library_root.as_ref()
    }

    /// Returns the platform services the product binds.
    pub fn platform_services(&self) -> &[PlatformServiceBinding] {
        &self.platform_services
    }

    /// Creates the compilation request for the product's `sources`.
    ///
    /// Callers add the dependency interfaces and any interface export, because only they know where those come from.
    pub fn compilation_request(&self, sources: Vec<SourceInput>, options: CompilationOptions) -> CompilationRequest {
        let mut request = CompilationRequest::with_options(self.source_package.clone(), sources, options)
            .with_platform_services(self.platform_services.iter().cloned());

        if self.source_authority.is_standard_library() {
            request = request.with_standard_library_source_authority();
        }

        if let Some(package) = &self.refused_trusted_package {
            // The request keeps the package that its diagnostics name.
            request = request.with_refused_trusted_code(package.clone());
        }

        if let Some(root) = &self.standard_library_root {
            // The request keeps the selected immutable bundle-root identity.
            request = request.with_standard_library_root(root.clone());
        }

        request
    }
}

/// Returns whether a build of `graph` accepts trusted code from `package`.
///
/// The packages of the standard library need no permission, and no other package can have their authority.
fn accepts_trusted_code(graph: &ProjectGraph, package: &PackageIdentity) -> bool {
    graph.source_authority().is_standard_library()
        || graph
            .package(package)
            .unwrap_or_else(|| panic!("validated project graph must contain package {package:?}"))
            .accepts_trusted_code()
}

/// Returns the target of a workspace that lists none. It is the selected target triple, or else the system that runs
/// the command.
pub fn default_target(selected: Option<&CommandLineText>) -> Option<NativeTarget> {
    selected
        .and_then(|selected| NativeTarget::for_triple(selected.as_str()))
        .or_else(NativeTarget::current)
}

/// Loads the workspace at `workspace_root` with the package source authority that the command selected.
///
/// A workspace that lists no targets is built for `default_target`.
pub fn load_workspace_graph(
    workspace_root: &Path,
    source_authority: PackageSourceAuthority,
    default_target: Option<NativeTarget>,
) -> Result<ProjectGraph, DiagnosticBag> {
    load_project_graph_for(workspace_root, source_authority, default_target)
        .map_err(|error| DiagnosticBag::single(error.into_diagnostic()))
}

/// Returns the products whose interfaces `product` compiles against for `target`, directly or through another
/// dependency.
pub fn product_dependencies(
    graph: &ProjectGraph,
    product: &ProjectProduct,
    target: BuildTarget,
) -> BTreeSet<ProductIdentity> {
    let mut dependencies = BTreeSet::new();
    let mut pending = direct_product_dependencies(graph, product, target);

    while let Some(identity) = pending.pop_first() {
        if !dependencies.insert(identity.clone()) {
            continue;
        }

        let dependency = graph
            .package(identity.package())
            .and_then(|package| package.products().iter().find(|product| product.identity() == &identity))
            .unwrap_or_else(|| panic!("validated project graph must contain dependency product {identity:?}"));

        pending.extend(direct_product_dependencies(graph, dependency, target));
    }

    dependencies
}

/// Returns the products that `product` depends on directly for `target`.
///
/// A test product also depends on the library it tests. The public standard library is a dependency only inside the
/// standard library workspace, because elsewhere it comes from the toolchain bundle.
pub fn direct_product_dependencies(
    graph: &ProjectGraph,
    product: &ProjectProduct,
    target: BuildTarget,
) -> BTreeSet<ProductIdentity> {
    let standard_library_source = graph.source_authority().is_standard_library();

    product
        .dependencies()
        .iter()
        .filter(|dependency| dependency.is_active_for(target))
        .map(|dependency| dependency.product().clone())
        .chain(
            product
                .tested_library()
                .filter(|library| standard_library_source || !is_toolchain_library_product(library))
                .cloned(),
        )
        .collect()
}

/// A test product compiles its sources as a package of their own beside the library it tests.
fn source_package(product: &ProjectProduct) -> PackageIdentity {
    if product.tested_library().is_none() {
        return product.identity().package().clone();
    }

    PackageIdentity::try_new(format!(
        "{}.tests.{}",
        product.identity().package().as_str(),
        product.identity().name()
    ))
    .expect("validated project product must form a nonempty source package identity")
}

/// Returns whether the toolchain gives this product to every program.
pub fn is_toolchain_library_product(product: &ProductIdentity) -> bool {
    is_toolchain_library_package(product.package()) && product.name() == PUBLIC_STANDARD_LIBRARY_PRODUCT_IDENTITY
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use bray_compilation::PackageSourceAuthority;
    use bray_project::{load_project_graph, load_standard_library_project_graph};
    use bray_standard_library::StandardLibraryRoot;
    use bray_symbols::PackageIdentity;

    use super::{ProductCompilationInputs, direct_product_dependencies, product_dependencies};

    fn bundle() -> StandardLibraryRoot {
        let directory = bray_testing::temporary_directory();

        StandardLibraryRoot::try_new(directory.path().join("standard-library")).expect("a test directory is absolute")
    }

    #[test]
    fn an_ordinary_product_compiles_against_the_toolchain_bundle() {
        let workspace = bray_testing::temporary_directory();

        std::fs::create_dir_all(workspace.path().join("app").join("src")).expect("the package directory is created");

        std::fs::write(
            workspace.path().join("bray-workspace.json"),
            r#"{
                "format": 1,
                "package": {"version": "0.1.0"},
                "output_root": "build",
                "targets": [{"name": "native", "identity": "x86_64-unknown-linux-gnu"}],
                "packages": [{"path": "app", "role": "root", "features": []}]
            }"#,
        )
        .expect("the workspace manifest is written");

        std::fs::write(
            workspace.path().join("app").join("bray-package.json"),
            r#"{
                "format": 1,
                "identity": "example.application",
                "version": {"workspace": true},
                "features": [],
                "source_roots": [{"name": "main", "path": "src"}],
                "products": [
                    {
                        "name": "application",
                        "kind": "executable",
                        "source_roots": ["main"],
                        "targets": ["native"],
                        "dependencies": [],
                        "outputs": ["executable"]
                    }
                ]
            }"#,
        )
        .expect("the package manifest is written");

        let graph = load_project_graph(workspace.path()).expect("the test workspace loads");
        let product = &graph.packages()[0].products()[0];
        let bundle = bundle();

        assert_eq!(
            ProductCompilationInputs::for_project_product(&graph, product, Some(&bundle)),
            ProductCompilationInputs::new(
                PackageIdentity::try_new("example.application").expect("the package identity is valid"),
                PackageSourceAuthority::Ordinary,
                Some(product.identity().package().clone()),
                Some(bundle),
                Vec::new(),
            )
        );
    }

    #[test]
    fn a_standard_library_test_product_compiles_its_own_source_package_from_source() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../library");
        let graph = load_standard_library_project_graph(&root).expect("the repository standard library loads");

        let api = graph
            .packages()
            .iter()
            .flat_map(|package| package.products())
            .find(|product| product.identity().name() == "api")
            .expect("the standard library has an API test product");

        let inputs = ProductCompilationInputs::for_project_product(&graph, api, Some(&bundle()));

        assert_eq!(inputs.source_package().as_str(), "std.tests.api");
        assert_eq!(inputs.source_authority(), PackageSourceAuthority::StandardLibrary);
        assert!(inputs.accepts_trusted_code());
        assert_eq!(inputs.standard_library_root(), None);
    }

    #[test]
    fn a_test_product_depends_on_the_library_it_tests() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../library");
        let graph = load_standard_library_project_graph(&root).expect("the repository standard library loads");

        let api = graph
            .packages()
            .iter()
            .flat_map(|package| package.products())
            .find(|product| product.identity().name() == "api")
            .expect("the standard library has an API test product");

        let target = *api.targets().first().expect("the API test product has a target");
        let tested = api.tested_library().expect("the API test product tests a library");

        assert!(direct_product_dependencies(&graph, api, target).contains(tested));
        assert!(product_dependencies(&graph, api, target).contains(tested));
    }
}
