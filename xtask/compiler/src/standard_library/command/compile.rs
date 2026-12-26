use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use bray_compilation::{
    BuildConfiguration, Compilation, CompilationProfileReport, ProductEmissionInputs, SelectedTarget, WorkerBudget,
};
use bray_emitter::{
    ArtifactKind, ArtifactRequirement, EmissionOutcome, EmissionRequest, EmissionStatus, ManagedFilesystemDestination,
    ManagedOutputDirectory, OutputSink, ReplacementPolicy, RequestedArtifact, RequestedArtifactDestination,
};
use bray_linker::NativeExternalToolHost;
use bray_project::{ProjectProduct, load_standard_library_project_graph};
use bray_symbols::{NativeLinkRequirement, PackageVersion, ProductKind};
use bray_target::{NativeTarget, TargetIdentity, TargetOutputDescription, TargetOutputKind};
use bray_tooling::{load_llvm_compilation, native_linker};
use xtask::workspace;

use super::core::{standard_library_product, standard_library_version};
use super::error::BuildError;
use super::options::BuildProfileOptions;

/// The compiled standard library of one target with its platform providers.
pub(super) struct BuiltTarget {
    pub(super) selected: SelectedTarget,
    pub(super) native: NativeTarget,
    pub(super) interface_bytes: Vec<u8>,
    pub(super) implementation_bytes: Vec<u8>,
    pub(super) archive_bytes: Vec<u8>,
    pub(super) native_links: Vec<NativeLinkRequirement>,
    pub(super) platform_archives: Vec<super::platform::BuiltPlatformArchive>,
    pub(super) compiler_profile: Option<CompilationProfileReport>,
}

/// Compiles the standard library and builds its platform providers for one target.
pub(super) fn build_target(
    product: &ProjectProduct,
    version: &PackageVersion,
    source_paths: &[PathBuf],
    target: &TargetIdentity,
    work: &Path,
    profile: Option<&BuildProfileOptions>,
) -> Result<BuiltTarget, BuildError> {
    if !super::platform::inventory_matches(product.platform_services()) {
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
    let output = work.join(target.as_str());

    fs::create_dir_all(&output).map_err(|error| BuildError::write(&output, error))?;

    let platform = xtask::progress::run("Building platform providers", || {
        super::platform::build_archives(&root, native, product.platform_services())
    })?;

    let (compilation, outcome) = compile(
        product,
        version,
        source_paths,
        &selected,
        native_links.clone(),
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
                .ok_or_else(|| BuildError::MissingCompilerProfile(target.clone()))
        })
        .transpose()?;

    let required_path = |kind| {
        emitted_paths(&outcome, kind)
            .into_iter()
            .next()
            .ok_or(BuildError::MissingEmittedArtifact(kind))
    };

    let interface_path = required_path(ArtifactKind::PackageInterface)?;
    let implementation_path = required_path(ArtifactKind::PackageImplementation)?;
    let archive_path = required_path(ArtifactKind::StaticLibrary)?;

    let interface_bytes = fs::read(&interface_path).map_err(|error| BuildError::read(&interface_path, error))?;

    let implementation_bytes =
        fs::read(&implementation_path).map_err(|error| BuildError::read(&implementation_path, error))?;

    let archive_bytes = fs::read(&archive_path).map_err(|error| BuildError::read(&archive_path, error))?;

    Ok(BuiltTarget {
        selected,
        native,
        interface_bytes,
        implementation_bytes,
        archive_bytes,
        native_links,
        platform_archives: platform,
        compiler_profile,
    })
}

/// Compiles the standard library and emits the given artifacts below the work directory.
#[expect(
    clippy::too_many_arguments,
    reason = "a bundle and a test choose the sources, the target, the artifacts and the profile independently"
)]
fn compile(
    product: &ProjectProduct,
    version: &PackageVersion,
    source_paths: &[PathBuf],
    selected: &SelectedTarget,
    native_links: Vec<NativeLinkRequirement>,
    work: &Path,
    artifacts: &[TargetOutputKind],
    profile: Option<&BuildProfileOptions>,
) -> Result<(Compilation, EmissionOutcome), BuildError> {
    let target = selected.profile().identity();

    let native = selected
        .build_target()
        .ok_or_else(|| BuildError::UnsupportedTarget(target.clone()))?
        .native();

    let output_directory = ManagedOutputDirectory::try_new(target.as_str()).ok_or(BuildError::InvalidIdentity)?;
    let destination = ManagedFilesystemDestination::new(work, output_directory);

    let request = super::source::request_with_native_links(
        product,
        version,
        source_paths,
        selected,
        WorkerBudget::default(),
        native_links,
    )?;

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
            native_linker(native, None, work, Arc::new(NativeExternalToolHost::default())).map_err(|error| {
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

    let product = standard_library_product(&graph).map_err(|error| error.to_string())?;
    let version = standard_library_version(&graph).map_err(|error| error.to_string())?;
    let sources = product.sources().iter().map(|path| path.beneath(source)).collect::<Vec<_>>();
    let selected = SelectedTarget::for_native(target);

    let native_links = crate::standard_library::os_bindings::native_links(selected.profile().identity())?;

    let (_, outcome) = compile(
        product,
        version,
        &sources,
        &selected,
        native_links,
        work,
        &[TargetOutputKind::BackendBitcode],
        None,
    )
    .map_err(|error| error.to_string())?;

    Ok(emitted_paths(&outcome, ArtifactKind::BackendBitcode))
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
