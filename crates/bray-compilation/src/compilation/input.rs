use bray_codegen::CodegenConfiguration;
use bray_diagnostics::DiagnosticBag;
use bray_source::SourceStore;
use bray_symbols::{ImportedInterfaceId, NativeLinkRequirement, PackageIdentity, ProductKind};

use super::Compilation;
use crate::fact::{CompilationInputKey, CompilationInputs};
use crate::request::{CompilationOptions, DependencyInterfaceInput, PackageInterfaceExportRequest};

#[expect(
    clippy::too_many_arguments,
    reason = "compilation input identity combines all independent immutable source, dependency, runtime, export, and backend inputs"
)]
pub(super) fn compilation_inputs(
    package_identity: &PackageIdentity,
    package_source_authority: crate::PackageSourceAuthority,
    refused_trusted_package: Option<&PackageIdentity>,
    standard_library: Option<&bray_standard_library::StandardLibraryResolver>,
    native_dependencies: &[bray_package_interface::PackageArtifactInput],
    options: &CompilationOptions,
    sources: &SourceStore,
    source_diagnostics: &DiagnosticBag,
    dependency_interfaces: &[DependencyInterfaceInput],
    platform_services: &[bray_runtime_interface::PlatformServiceBinding],
    runtime_roles: &[bray_runtime_interface::RuntimeRoleSourceBinding],
    package_interface_export: Option<&PackageInterfaceExportRequest>,
    codegen: Option<&CodegenConfiguration>,
) -> CompilationInputs {
    let mut inputs = CompilationInputs::default();

    insert_package_inputs(
        &mut inputs,
        package_identity,
        package_source_authority,
        standard_library,
        native_dependencies,
    );

    inputs.insert(CompilationInputKey::RefusedTrustedPackage, &refused_trusted_package);

    insert_source_inputs(&mut inputs, sources, source_diagnostics);
    insert_option_inputs(&mut inputs, options);
    insert_dependency_inputs(&mut inputs, dependency_interfaces);

    insert_product_inputs(&mut inputs, platform_services, runtime_roles, package_interface_export, codegen);

    inputs
}

fn insert_package_inputs(
    inputs: &mut CompilationInputs,
    package_identity: &PackageIdentity,
    package_source_authority: crate::PackageSourceAuthority,
    standard_library: Option<&bray_standard_library::StandardLibraryResolver>,
    native_dependencies: &[bray_package_interface::PackageArtifactInput],
) {
    inputs.insert(CompilationInputKey::PackageIdentity, package_identity);

    inputs.insert(CompilationInputKey::PackageSourceAuthority, &package_source_authority);

    inputs.insert(
        CompilationInputKey::StandardLibrary,
        &standard_library.map(|resolver| resolver.root().path()),
    );

    inputs.insert(CompilationInputKey::NativeDependencies, &native_dependencies);
}

fn insert_source_inputs(inputs: &mut CompilationInputs, sources: &SourceStore, source_diagnostics: &DiagnosticBag) {
    let source_set = sources
        .iter()
        .map(|source| (source.source_id(), source.identity()))
        .collect::<Vec<_>>();

    inputs.insert(CompilationInputKey::SourceSet, &source_set);

    for source in sources.iter() {
        inputs.insert(CompilationInputKey::Source(source.source_id()), source);
    }

    inputs.insert(CompilationInputKey::SourceDiagnostics, source_diagnostics);
}

fn insert_option_inputs(inputs: &mut CompilationInputs, options: &CompilationOptions) {
    inputs.insert(CompilationInputKey::ProductKind, &options.product_kind());

    inputs.insert(CompilationInputKey::IsForDevelopment, &options.is_for_development());

    inputs.insert(CompilationInputKey::SelectedTarget, options.selected_target());

    inputs.insert(CompilationInputKey::NativeLinkInputs, options.native_link_inputs());
}

fn insert_dependency_inputs(inputs: &mut CompilationInputs, dependencies: &[DependencyInterfaceInput]) {
    let dependency_set = dependencies
        .iter()
        .map(|input| (input.package(), input.product()))
        .collect::<Vec<_>>();

    inputs.insert(CompilationInputKey::DependencySet, &dependency_set);

    for (index, input) in dependencies.iter().enumerate() {
        let Some(interface) = ImportedInterfaceId::try_from_index(index) else {
            continue;
        };

        insert_dependency_input(inputs, interface, input);
    }
}

fn insert_dependency_input(
    inputs: &mut CompilationInputs,
    interface: ImportedInterfaceId,
    input: &DependencyInterfaceInput,
) {
    let interface_value = (
        input.package(),
        input.product(),
        input.artifact_path(),
        input.dependency_span(),
        input.language_revision(),
        input.interface_input(),
    );

    inputs.insert(CompilationInputKey::DependencyInterface(interface), &interface_value);

    let implementation_value = input.implementation_input();

    inputs.insert(CompilationInputKey::DependencyImplementation(interface), &implementation_value);
}

fn insert_product_inputs(
    inputs: &mut CompilationInputs,
    platform_services: &[bray_runtime_interface::PlatformServiceBinding],
    runtime_roles: &[bray_runtime_interface::RuntimeRoleSourceBinding],
    package_interface_export: Option<&PackageInterfaceExportRequest>,
    codegen: Option<&CodegenConfiguration>,
) {
    inputs.insert(CompilationInputKey::PlatformServices, platform_services);
    inputs.insert(CompilationInputKey::RuntimeRoles, runtime_roles);

    inputs.insert(CompilationInputKey::PackageInterfaceExport, &package_interface_export);

    inputs.insert(
        CompilationInputKey::CodegenConfiguration,
        &codegen.map(CodegenConfiguration::selected),
    );
}

impl Compilation {
    pub(super) fn product_kind(&self) -> ProductKind {
        self.record_input(CompilationInputKey::ProductKind);

        self.state.options.product_kind()
    }

    /// Returns whether this compilation makes only development builds.
    pub(super) fn is_for_development(&self) -> bool {
        self.record_input(CompilationInputKey::IsForDevelopment);

        self.state.options.is_for_development()
    }

    /// Returns the package whose trusted code this build refuses.
    pub(super) fn refused_trusted_package(&self) -> Option<&PackageIdentity> {
        self.record_input(CompilationInputKey::RefusedTrustedPackage);

        self.state.refused_trusted_package.as_ref()
    }

    pub(super) fn requested_target(&self) -> &crate::SelectedTarget {
        self.record_input(CompilationInputKey::SelectedTarget);

        self.state.options.selected_target()
    }

    pub(super) fn native_link_inputs(&self) -> &[NativeLinkRequirement] {
        self.record_input(CompilationInputKey::NativeLinkInputs);

        self.state.options.native_link_inputs()
    }

    pub(super) fn dependency_interface_count(&self) -> usize {
        self.record_input(CompilationInputKey::DependencySet);

        self.state.dependency_interfaces.len()
    }

    pub(super) fn dependency_interfaces(&self) -> &[DependencyInterfaceInput] {
        self.record_input(CompilationInputKey::DependencySet);

        &self.state.dependency_interfaces
    }

    pub(super) fn dependency_interface(&self, interface: ImportedInterfaceId) -> Option<&DependencyInterfaceInput> {
        self.record_input(CompilationInputKey::DependencyInterface(interface));

        self.state.dependency_interfaces.get(interface.to_index()?)
    }

    pub(super) fn record_dependency_implementation(&self, interface: ImportedInterfaceId) {
        self.record_input(CompilationInputKey::DependencyImplementation(interface));
    }

    pub(super) fn platform_services(&self) -> &[bray_runtime_interface::PlatformServiceBinding] {
        self.record_input(CompilationInputKey::PlatformServices);

        &self.state.platform_services
    }

    pub(super) fn runtime_roles(&self) -> &[bray_runtime_interface::RuntimeRoleSourceBinding] {
        self.record_input(CompilationInputKey::RuntimeRoles);

        &self.state.runtime_roles
    }

    pub(super) fn package_interface_export_request(&self) -> Option<&PackageInterfaceExportRequest> {
        self.record_input(CompilationInputKey::PackageInterfaceExport);

        self.state.package_interface_export.as_ref()
    }

    pub(super) fn native_dependency_inputs(&self) -> &[bray_package_interface::PackageArtifactInput] {
        self.record_input(CompilationInputKey::NativeDependencies);

        &self.state.native_dependencies
    }

    pub(super) fn record_codegen_configuration(&self) {
        self.record_input(CompilationInputKey::CodegenConfiguration);
    }

    pub(super) fn record_input(&self, key: CompilationInputKey) {
        self.state
            .fact_runtime
            .record_input(key)
            .unwrap_or_else(|error| panic!("compilation input tracking must succeed: {error:?}"));
    }
}
