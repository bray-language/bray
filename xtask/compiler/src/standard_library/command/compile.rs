use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use bray_compilation::{
    BuildConfiguration, Compilation, CompilationProfileReport, DependencyInterfaceInput, ProductEmissionInputs,
    SelectedTarget, WorkerBudget,
};
use bray_emitter::{
    ArtifactKind, ArtifactRequirement, EmissionOutcome, EmissionRequest, EmissionStatus, ManagedFilesystemDestination,
    ManagedOutputDirectory, OutputSink, ReplacementPolicy, RequestedArtifact, RequestedArtifactDestination,
};
use bray_linker::NativeExternalToolHost;
use bray_package_interface::{InterfaceLanguageRevision, InterfaceProductIdentity, PackageArtifactInput};
use bray_project::load_standard_library_project_graph;
use bray_symbols::{NativeLinkRequirement, PackageIdentity, ProductKind};
use bray_target::{NativeTarget, TargetIdentity, TargetOutputDescription, TargetOutputKind};
use bray_tooling::{load_llvm_compilation, native_linker};
use xtask::workspace;

use super::error::BuildError;
use super::options::BuildProfileOptions;
use super::source::{LibraryPackage, library_packages};

/// The compiled standard library of one target with its platform providers.
pub(super) struct BuiltTarget {
    pub(super) selected: SelectedTarget,
    pub(super) native: NativeTarget,
    pub(super) packages: Vec<BuiltPackage>,
    pub(super) native_links: Vec<NativeLinkRequirement>,
    pub(super) platform_archives: Vec<super::platform::BuiltPlatformArchive>,
}

/// One compiled package of the standard library.
pub(super) struct BuiltPackage {
    pub(super) identity: PackageIdentity,
    pub(super) interface_bytes: Vec<u8>,
    pub(super) implementation_bytes: Vec<u8>,
    pub(super) archive_bytes: Vec<u8>,
    pub(super) compiler_profile: Option<CompilationProfileReport>,
}

/// Compiles the standard library and builds its platform providers for one target.
pub(super) fn build_target(
    packages: &[LibraryPackage<'_>],
    target: &TargetIdentity,
    work: &Path,
    profile: Option<&BuildProfileOptions>,
) -> Result<BuiltTarget, BuildError> {
    let platform_services = packages
        .iter()
        .flat_map(|package| package.product.platform_services())
        .cloned()
        .collect::<Vec<_>>();

    if !super::platform::inventory_matches(&platform_services) {
        return Err(BuildError::Manifest(
            "platform provider roles are missing or duplicated in the standard library".to_owned(),
        ));
    }

    let selected = SelectedTarget::for_identity(target).ok_or_else(|| BuildError::UnsupportedTarget(target.clone()))?;

    let native = selected
        .build_target()
        .ok_or_else(|| BuildError::UnsupportedTarget(target.clone()))?
        .native();

    let native_links = crate::standard_library::os_bindings::native_links(selected.profile().identity())
        .map_err(BuildError::OsBindings)?;

    let root = workspace::root().map_err(BuildError::Workspace)?;

    let platform_archives = xtask::progress::run("Building platform providers", || {
        super::platform::build_archives(&root, native, &platform_services)
    })?;

    let mut built_packages = Vec::new();
    let mut dependencies = Vec::new();

    for package in packages {
        let (built, input) = build_package(package, &dependencies, &selected, native_links.clone(), work, profile)?;

        built_packages.push(built);
        dependencies.push(input);
    }

    Ok(BuiltTarget {
        selected,
        native,
        packages: built_packages,
        native_links,
        platform_archives,
    })
}

/// Compiles one package and returns it also as an input of the packages that use it.
fn build_package(
    package: &LibraryPackage<'_>,
    dependencies: &[DependencyInterfaceInput],
    selected: &SelectedTarget,
    native_links: Vec<NativeLinkRequirement>,
    work: &Path,
    profile: Option<&BuildProfileOptions>,
) -> Result<(BuiltPackage, DependencyInterfaceInput), BuildError> {
    let (compilation, outcome) = compile(
        package,
        dependencies,
        selected,
        native_links,
        work,
        &[
            TargetOutputKind::PackageInterface,
            TargetOutputKind::PackageImplementation,
            TargetOutputKind::StaticLibrary,
        ],
        profile,
    )?;

    let compiler_profile = profile
        .map(|_| {
            compilation
                .profile_report()
                .ok_or_else(|| BuildError::MissingCompilerProfile(selected.profile().identity().clone()))
        })
        .transpose()?;

    let emitted = |kind| {
        let path = emitted_paths(&outcome, kind)
            .into_iter()
            .next()
            .ok_or(BuildError::MissingEmittedArtifact(kind))?;

        let bytes = fs::read(&path).map_err(|error| BuildError::read(&path, error))?;

        Ok::<_, BuildError>((path, bytes))
    };

    let (interface_path, interface_bytes) = emitted(ArtifactKind::PackageInterface)?;

    let (implementation_path, implementation_bytes) = emitted(ArtifactKind::PackageImplementation)?;

    let (_, archive_bytes) = emitted(ArtifactKind::StaticLibrary)?;

    let identity = package.product.identity().package();

    let product =
        InterfaceProductIdentity::try_new(package.product.identity().name()).ok_or(BuildError::InvalidIdentity)?;

    let input = DependencyInterfaceInput::new(
        identity.clone(),
        product,
        interface_path,
        interface_bytes.as_slice(),
        InterfaceLanguageRevision::new(0),
    )
    .with_implementation_input(PackageArtifactInput::file(implementation_path, None));

    let built = BuiltPackage {
        identity: identity.clone(),
        interface_bytes,
        implementation_bytes,
        archive_bytes,
        compiler_profile,
    };

    Ok((built, input))
}

/// Compiles one package of the standard library and emits the given artifacts below the work directory.
fn compile(
    package: &LibraryPackage<'_>,
    dependencies: &[DependencyInterfaceInput],
    selected: &SelectedTarget,
    native_links: Vec<NativeLinkRequirement>,
    work: &Path,
    artifacts: &[TargetOutputKind],
    profile: Option<&BuildProfileOptions>,
) -> Result<(Compilation, EmissionOutcome), BuildError> {
    let product = package.product;
    let target = selected.profile().identity();

    let native = selected
        .build_target()
        .ok_or_else(|| BuildError::UnsupportedTarget(target.clone()))?
        .native();

    let output_directory = ManagedOutputDirectory::try_new(target.as_str()).ok_or(BuildError::InvalidIdentity)?;
    let work = work.join(product.identity().package().as_str());

    fs::create_dir_all(&work).map_err(|error| BuildError::write(&work, error))?;

    let destination = ManagedFilesystemDestination::new(&work, output_directory);

    let request = super::source::request(package, dependencies, selected, WorkerBudget::default(), native_links)?;

    let request = match profile {
        Some(profile) => request
            .with_profile(profile.configuration)
            .with_profile_product(product.identity().clone()),
        None => request,
    };

    let compilation = load_llvm_compilation(request).map_err(BuildError::CompilerUnavailable)?;

    let linker = artifacts
        .contains(&TargetOutputKind::StaticLibrary)
        .then(|| {
            native_linker(native, None, &work, Arc::new(NativeExternalToolHost::default())).map_err(|error| {
                BuildError::LinkerUnavailable {
                    target: target.clone(),
                    detail: format!("{error:?}"),
                }
            })
        })
        .transpose()?;

    let native_plan = xtask::progress::run("Planning the standard library native product", || {
        compilation.native_product_plan(
            product.identity().clone(),
            BuildConfiguration::Release,
            None,
            [],
            linker
                .as_ref()
                .map(|linker| (linker.linker(), bray_linker::LinkedProductKind::StaticLibrary)),
        )
    })
    .map_err(|error| {
        xtask::progress::message("Collecting standard-library diagnostics");

        BuildError::compilation_failed(
            target.clone(),
            format!("{error:?}"),
            [Some(compilation.check_diagnostics()), error.diagnostics()]
                .into_iter()
                .flatten(),
            compilation.sources(),
        )
    })?;

    let output_description = TargetOutputDescription::for_native(native, artifacts.iter().copied());

    let request = EmissionRequest::try_new(
        product.identity().clone(),
        ProductKind::Library,
        None,
        target.clone(),
        RequestedArtifactDestination::FilesystemDirectory(destination),
        artifacts
            .iter()
            .map(|kind| RequestedArtifact::new(ArtifactKind::from(*kind), ArtifactRequirement::Required)),
        ReplacementPolicy::RequireAbsent,
    )
    .map_err(|error| BuildError::EmissionRequest(format!("{error:?}")))?
    .with_storage_profile(BuildConfiguration::Release.as_str());

    let inputs = ProductEmissionInputs::new(&output_description);

    let inputs = match &linker {
        Some(linker) => inputs.with_native_product(&native_plan, linker.linker()),
        None => inputs.with_native_codegen(&native_plan),
    };

    let outcome = xtask::progress::run("Emitting standard library artifacts", || {
        compilation.emit_product(request, inputs).map_err(|error| {
            BuildError::emission(
                format!("{:?}", error.kind()),
                [compilation.check_diagnostics(), error.diagnostics()],
                compilation.sources(),
            )
        })
    })?;

    if !matches!(outcome.status(), EmissionStatus::Complete) {
        return Err(BuildError::compilation_failed(
            target.clone(),
            format!("{:?}", outcome.status()),
            [outcome.diagnostics()],
            compilation.sources(),
        ));
    }

    Ok((compilation, outcome))
}

/// Compiles the standard library to one bitcode file for each of its units, for a test that changes its code.
pub(crate) fn compile_bitcode(source: &Path, target: NativeTarget, work: &Path) -> Result<Vec<PathBuf>, String> {
    let graph = load_standard_library_project_graph(source).map_err(|error| format!("{error:?}"))?;

    let packages = library_packages(&graph, source).map_err(|error| error.to_string())?;
    let selected = SelectedTarget::for_native(target);

    let native_links = crate::standard_library::os_bindings::native_links(selected.profile().identity())?;

    let mut dependencies = Vec::new();
    let mut paths = Vec::new();

    for package in &packages {
        let (compilation, outcome) = compile(
            package,
            &dependencies,
            &selected,
            native_links.clone(),
            work,
            &[TargetOutputKind::BackendBitcode],
            None,
        )
        .map_err(|error| error.to_string())?;

        let name = package.product.identity().package().as_str();

        dependencies.push(crate::standard_library::dependency_input(&compilation, name)?);
        paths.extend(emitted_paths(&outcome, ArtifactKind::BackendBitcode));
    }

    Ok(paths)
}

fn emitted_paths(outcome: &EmissionOutcome, kind: ArtifactKind) -> Vec<PathBuf> {
    outcome
        .artifacts()
        .artifacts()
        .iter()
        .filter(|artifact| artifact.id().kind() == kind)
        .filter_map(|artifact| match artifact.sink() {
            OutputSink::ManagedFilesystem { .. } => outcome
                .generation()
                .and_then(|generation| generation.artifact_path(artifact.id())),
            OutputSink::Filesystem(path) => Some(path.clone()),
            OutputSink::Memory { .. } | OutputSink::Stream(_) => None,
        })
        .collect()
}
