use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use bray_compilation::CompilationProfileReport;
use bray_project::{ProjectGraph, ProjectProduct, load_standard_library_project_graph};
use bray_standard_library::{
    PUBLIC_STANDARD_LIBRARY_PACKAGE_IDENTITY, PUBLIC_STANDARD_LIBRARY_PRODUCT_IDENTITY,
    STANDARD_LIBRARY_MANIFEST_FILE_NAME, StandardLibraryArtifact, StandardLibraryArtifactKind,
    StandardLibraryBundleManifest, StandardLibraryTargetArtifacts, decode_standard_library_manifest,
    encode_standard_library_manifest, standard_library_target_artifact_directory,
};
use bray_symbols::{NativeLinkRequirement, PackageIdentity, PackageVersion};
use bray_target::{NativeTarget, TargetIdentity, TargetOutputKind, TargetOutputName};

use super::compile::{BuiltTarget, build_target};
use super::error::BuildError;
use super::options::{BuildOptions, BuildProfileOptions, path_argument, required_argument};
use super::profile::write_compiler_profiles;
use crate::bundle::DirectoryPublication;
use xtask::workspace;

const USAGE: &str = "usage: cargo xtask standard-library \
    <build --output <directory> [--source <directory>] [--target <triple>] \
        [--profile <summary|trace> --profile-output <directory>] | \
    os-bindings <generate [--check] | probe [--target <triple>] --sdk-root <path> [--compiler-root <path>] \
        [--any-revision] [--compile-only]> | \
    unicode <generate [--check]> | \
    test [--part <unicode|provider-retention|interoperability|api|outcomes>] [--target <triple>] \
        [--profile-output <directory>] | verify>";

pub(crate) fn run(mut arguments: impl Iterator<Item = String>) -> ExitCode {
    let result = match arguments.next().as_deref() {
        Some("build") => BuildOptions::parse(arguments).and_then(BuildOptions::build),
        Some("os-bindings") => crate::standard_library::os_bindings::run(arguments)
            .map(|()| PathBuf::new())
            .map_err(BuildError::OsBindings),
        Some("unicode") => crate::standard_library::unicode::data::run(arguments)
            .map(|()| PathBuf::new())
            .map_err(BuildError::UnicodeData),
        Some("test") => native_test(arguments).map(|()| PathBuf::new()),
        Some("verify") => super::verification::verify(arguments).map(|()| PathBuf::new()),
        _ => Err(BuildError::Usage),
    };

    match result {
        Ok(manifest) if !manifest.as_os_str().is_empty() => {
            println!("{}", manifest.display());

            ExitCode::SUCCESS
        }
        Ok(_) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");

            if error.is_wrong_usage() {
                eprintln!("{USAGE}");
            }

            ExitCode::FAILURE
        }
    }
}

fn native_test(mut arguments: impl Iterator<Item = String>) -> Result<(), BuildError> {
    let options = native_test_options(&mut arguments)?;

    crate::standard_library::native::test(&options.parts, options.target, options.profile_output.as_deref())
}

struct NativeTestOptions {
    parts: Vec<super::super::native::TestPart>,
    target: Option<NativeTarget>,
    profile_output: Option<PathBuf>,
}

fn native_test_options(arguments: &mut impl Iterator<Item = String>) -> Result<NativeTestOptions, BuildError> {
    let mut parts = Vec::new();
    let mut target = None;
    let mut profile_output = None;

    while let Some(argument) = arguments.next() {
        match argument.as_str() {
            "--part" => {
                let value = required_argument(arguments, "--part")?;

                let value =
                    super::super::native::TestPart::parse(&value).ok_or(BuildError::UnexpectedArgument(value))?;

                if !parts.contains(&value) {
                    parts.push(value);
                }
            }
            "--target" if target.is_none() => {
                let value = required_argument(arguments, "--target")?;

                target = Some(crate::bundle::parse_target(value).map_err(BuildError::BuildOptions)?);
            }
            "--profile-output" if profile_output.is_none() => {
                profile_output = Some(path_argument(arguments, "--profile-output")?);
            }
            _ => return Err(BuildError::UnexpectedArgument(argument)),
        }
    }

    let profile_output = profile_output
        .map(|path| {
            std::path::absolute(&path).map_err(|error| {
                BuildError::conformance("native profile", format!("could not resolve output: {error}"))
            })
        })
        .transpose()?;

    Ok(NativeTestOptions { parts, target, profile_output })
}

pub(in crate::standard_library) fn compare_bundles(first: &Path, second: &Path) -> Result<(), BuildError> {
    let first_manifest_bytes = read_manifest_bytes(first)?;
    let second_manifest_bytes = read_manifest_bytes(second)?;

    if first_manifest_bytes != second_manifest_bytes {
        return Err(BuildError::NonReproducibleManifest);
    }

    let first_manifest = decode_manifest(&first_manifest_bytes)?;

    for artifact in first_manifest
        .targets()
        .iter()
        .flat_map(StandardLibraryTargetArtifacts::artifacts)
    {
        compare_artifact(first, second, artifact)?;
    }

    Ok(())
}

/// Requires the bundle's manifest to decode, to list a target, and to list only artifacts that exist in the bundle.
pub(crate) fn verify_bundle_completeness(bundle: &Path) -> Result<(), String> {
    let manifest = read_manifest(bundle).map_err(|error| error.to_string())?;
    let manifest_path = bundle.join(STANDARD_LIBRARY_MANIFEST_FILE_NAME);

    if manifest.targets().is_empty() {
        return Err(BuildError::conformance(
            "bundle-completeness",
            format!("manifest {} lists no target", manifest_path.display()),
        )
        .to_string());
    }

    for artifact in manifest.targets().iter().flat_map(StandardLibraryTargetArtifacts::artifacts) {
        if !artifact.beneath(bundle).is_file() {
            return Err(BuildError::conformance(
                "bundle-completeness",
                format!(
                    "manifest {} lists artifact {}, which is missing",
                    manifest_path.display(),
                    artifact.path()
                ),
            )
            .to_string());
        }
    }

    Ok(())
}

pub(in crate::standard_library) fn read_manifest(root: &Path) -> Result<StandardLibraryBundleManifest, BuildError> {
    let bytes = read_manifest_bytes(root)?;

    decode_manifest(&bytes)
}

fn read_manifest_bytes(root: &Path) -> Result<Vec<u8>, BuildError> {
    let path = root.join(STANDARD_LIBRARY_MANIFEST_FILE_NAME);

    fs::read(&path).map_err(|error| BuildError::read(&path, error))
}

fn decode_manifest(bytes: &[u8]) -> Result<StandardLibraryBundleManifest, BuildError> {
    decode_standard_library_manifest(bytes).map_err(|error| BuildError::Manifest(format!("{error:?}")))
}

fn compare_artifact(first: &Path, second: &Path, artifact: &StandardLibraryArtifact) -> Result<(), BuildError> {
    let first_path = artifact.beneath(first);
    let second_path = artifact.beneath(second);

    let first_bytes = fs::read(&first_path).map_err(|error| BuildError::read(&first_path, error))?;

    let second_bytes = fs::read(&second_path).map_err(|error| BuildError::read(&second_path, error))?;

    if first_bytes != second_bytes {
        return Err(BuildError::NonReproducibleArtifact(artifact.path().to_owned()));
    }

    Ok(())
}

pub(in crate::standard_library) fn build(source: &Path, output: &Path) -> Result<PathBuf, BuildError> {
    build_selected_targets(source, output, None, None)
}

pub(super) fn build_selected_targets(
    source: &Path,
    output: &Path,
    target: Option<NativeTarget>,
    profile: Option<&BuildProfileOptions>,
) -> Result<PathBuf, BuildError> {
    crate::standard_library::unicode::data::verify_source(source).map_err(BuildError::UnicodeData)?;

    let graph =
        load_standard_library_project_graph(source).map_err(|error| BuildError::Project(format!("{error:?}")))?;

    let product = standard_library_product(&graph)?;
    let version = standard_library_version(&graph)?;

    match target {
        Some(target) => {
            let target = TargetIdentity::try_new(target.as_str()).ok_or(BuildError::InvalidIdentity)?;

            build_product_bundle(product, version, source, output, std::slice::from_ref(&target), profile)
        }
        None => {
            let targets = product.targets().iter().map(|target| target.identity()).collect::<Vec<_>>();

            build_product_bundle(product, version, source, output, &targets, profile)
        }
    }
}

pub(crate) fn build_target_bundle(source: &Path, output: &Path, target: NativeTarget) -> Result<PathBuf, String> {
    build_selected_targets(source, output, Some(target), None).map_err(|error| error.to_string())
}

fn build_product_bundle(
    product: &ProjectProduct,
    version: &PackageVersion,
    source: &Path,
    output: &Path,
    targets: &[TargetIdentity],
    profile: Option<&BuildProfileOptions>,
) -> Result<PathBuf, BuildError> {
    if profile.is_none()
        && super::reuse::current(output, targets, |targets| super::reuse::input_identity(source, targets))?
    {
        xtask::progress::message("Reusing standard library bundle");

        return Ok(output.join(STANDARD_LIBRARY_MANIFEST_FILE_NAME));
    }

    let input = super::reuse::input_identity(source, targets)?;

    let publication = DirectoryPublication::begin(output, "bray-standard-library-").map_err(BuildError::Publication)?;

    let (manifest, profiles) = build_bundle(
        product,
        version,
        source,
        targets,
        publication.work(),
        publication.contents(),
        profile,
    )?;

    let bundle = publication.contents();
    let manifest_path = bundle.join(STANDARD_LIBRARY_MANIFEST_FILE_NAME);

    let manifest_bytes = encode_standard_library_manifest(&manifest);

    fs::write(&manifest_path, manifest_bytes).map_err(|error| BuildError::write(&manifest_path, error))?;

    crate::input_identity::write_digest(bundle, &input).map_err(BuildError::InputIdentity)?;

    let published = publication.publish().map_err(BuildError::Publication)?;

    if let Some(profile) = profile {
        write_compiler_profiles(&profile.output, &profiles)?;
    }

    Ok(published.join(STANDARD_LIBRARY_MANIFEST_FILE_NAME))
}

fn build_bundle(
    product: &ProjectProduct,
    version: &PackageVersion,
    workspace_root: &Path,
    targets: &[TargetIdentity],
    work: &Path,
    bundle: &Path,
    profile: Option<&BuildProfileOptions>,
) -> Result<(StandardLibraryBundleManifest, Vec<(TargetIdentity, CompilationProfileReport)>), BuildError> {
    let source_paths: Vec<_> = product.sources().iter().map(|source| source.beneath(workspace_root)).collect();

    let mut built_targets = Vec::new();
    let mut profiles = Vec::new();

    let root = workspace::root().map_err(BuildError::Workspace)?;
    let temporal_provenance_path = root.join("third-party/temporal/provenance.json");

    let temporal_provenance =
        fs::read(&temporal_provenance_path).map_err(|error| BuildError::read(&temporal_provenance_path, error))?;

    let unicode_metadata_path = root.join("standard-library/targets/unicode/metadata.json");

    let unicode_metadata =
        fs::read(&unicode_metadata_path).map_err(|error| BuildError::read(&unicode_metadata_path, error))?;

    for (index, target) in targets.iter().enumerate() {
        xtask::progress::item(
            index.saturating_add(1),
            targets.len(),
            &format!("Building the {} standard library", target.as_str()),
        );

        let built = xtask::progress::run(&format!("Compiling the {} standard library", target.as_str()), || {
            build_target(product, version, &source_paths, target, work, profile)
        })?;

        let BuiltTarget {
            selected,
            native,
            interface_bytes,
            implementation_bytes,
            archive_bytes,
            native_links,
            platform_archives,
            compiler_profile,
        } = built;

        if let Some(compiler_profile) = compiler_profile {
            profiles.push((target.clone(), compiler_profile));
        }

        let abi = selected.runtime_abi();

        let target_path = standard_library_target_artifact_directory(target, abi);

        let interface_path = format!("{target_path}/std.brayi");

        let interface = publish_bundle_artifact(
            bundle,
            StandardLibraryArtifactKind::PackageInterface,
            interface_path,
            &interface_bytes,
        )?;

        let implementation_path = format!("{target_path}/std.brayimpl");

        let file_name = standard_library_archive_name(native)?;
        let portable_path = format!("{target_path}/{file_name}");

        write_bundle_artifact(bundle, &portable_path, &archive_bytes)?;

        let archive = StandardLibraryArtifact::try_for_bytes(
            StandardLibraryArtifactKind::StaticLibrary,
            portable_path,
            &archive_bytes,
        )
        .map(|artifact| artifact.with_native_links(native_links))
        .map_err(|error| BuildError::Manifest(format!("{error:?}")))?;

        let compiler_support_bytes = crate::native_archive::target_compiler_support(native)
            .map_err(|error| BuildError::NativeArchive(error.to_string()))?;

        // Product links seed this package by its identity. Foreign packages prefix `native.`.
        let compiler_support_name = bray_standard_library::COMPILER_SUPPORT_PACKAGE_IDENTITY
            .strip_prefix("native.")
            .expect("compiler support is a foreign native package");

        let compiler_support_path =
            format!("{target_path}/{}", platform_abi_archive_name(native, compiler_support_name)?);

        let compiler_support = publish_bundle_artifact(
            bundle,
            StandardLibraryArtifactKind::StaticLibrary,
            compiler_support_path,
            &compiler_support_bytes,
        )?;

        let provenance_path = format!("{target_path}/temporal-provider.json");

        let provenance = publish_bundle_artifact(
            bundle,
            StandardLibraryArtifactKind::DependencyMetadata,
            provenance_path,
            &temporal_provenance,
        )?;

        let unicode_path = format!("{target_path}/unicode-data.json");

        let unicode = publish_bundle_artifact(
            bundle,
            StandardLibraryArtifactKind::DependencyMetadata,
            unicode_path,
            &unicode_metadata,
        )?;

        let configuration = bray_package_interface::PackageImplementationArtifact::try_from_bytes(
            implementation_bytes.as_slice(),
            bray_package_interface::InterfaceValidationLimits::default(),
        )
        .expect("the compiler produces a valid package implementation")
        .identity()
        .configuration()
        .clone();

        let foreign_package = |name: &str, archive: &[u8], links: &[NativeLinkRequirement]| {
            let bytes = crate::native_package::publish(name, configuration.clone(), archive, links)
                .map_err(BuildError::NativeArchive)?;

            let path = format!("{target_path}/{name}.brayimpl");

            write_bundle_artifact(bundle, &path, &bytes)?;

            StandardLibraryArtifact::try_for_bytes(StandardLibraryArtifactKind::NativeDependency, path, &bytes)
                .map_err(|error| BuildError::Manifest(format!("{error:?}")))
        };

        let support_package = foreign_package(compiler_support_name, &compiler_support_bytes, &[])?;

        let implementation = publish_bundle_artifact(
            bundle,
            StandardLibraryArtifactKind::PackageImplementation,
            implementation_path,
            &implementation_bytes,
        )?;

        let mut artifacts = vec![
            interface,
            implementation,
            archive,
            compiler_support,
            support_package,
        ];

        for platform in platform_archives {
            artifacts.push(foreign_package(platform.name, &platform.bytes, &platform.native_links)?);

            let platform_file_name = platform_abi_archive_name(native, platform.name)?;
            let platform_path = format!("{target_path}/{platform_file_name}");

            write_bundle_artifact(bundle, &platform_path, &platform.bytes)?;

            let platform_archive = StandardLibraryArtifact::try_for_bytes(
                StandardLibraryArtifactKind::PlatformServiceLibrary,
                platform_path,
                &platform.bytes,
            )
            .map(|artifact| artifact.with_platform_services(platform.roles.iter().copied()))
            .map(|artifact| artifact.with_native_links(platform.native_links))
            .map_err(|error| BuildError::Manifest(format!("{error:?}")))?;

            artifacts.push(platform_archive);
        }

        artifacts.push(provenance);
        artifacts.push(unicode);

        let target = StandardLibraryTargetArtifacts::try_new(target.clone(), abi, artifacts)
            .map_err(|error| BuildError::Manifest(format!("{error:?}")))?;

        built_targets.push(target);
    }

    let manifest = StandardLibraryBundleManifest::try_new(built_targets)
        .map_err(|error| BuildError::Manifest(format!("{error:?}")))?;

    Ok((manifest, profiles))
}

fn standard_library_archive_name(target: NativeTarget) -> Result<String, BuildError> {
    TargetOutputName::for_native(target.object_format(), TargetOutputKind::StaticLibrary)
        .file_name(PUBLIC_STANDARD_LIBRARY_PACKAGE_IDENTITY)
        .ok_or(BuildError::InvalidIdentity)
}

fn platform_abi_archive_name(target: NativeTarget, partition: &str) -> Result<String, BuildError> {
    TargetOutputName::for_native(target.object_format(), TargetOutputKind::StaticLibrary)
        .file_name(partition)
        .ok_or(BuildError::InvalidIdentity)
}

pub(in crate::standard_library) fn standard_library_version(
    graph: &ProjectGraph,
) -> Result<&PackageVersion, BuildError> {
    let package =
        PackageIdentity::try_new(PUBLIC_STANDARD_LIBRARY_PACKAGE_IDENTITY).ok_or(BuildError::InvalidIdentity)?;

    graph
        .package(&package)
        .map(bray_project::ProjectPackage::version)
        .ok_or(BuildError::MissingProduct)
}

pub(in crate::standard_library) fn standard_library_product(
    graph: &ProjectGraph,
) -> Result<&ProjectProduct, BuildError> {
    let package =
        PackageIdentity::try_new(PUBLIC_STANDARD_LIBRARY_PACKAGE_IDENTITY).ok_or(BuildError::InvalidIdentity)?;

    graph
        .package(&package)
        .and_then(|package| {
            package
                .products()
                .iter()
                .find(|product| product.identity().name() == PUBLIC_STANDARD_LIBRARY_PRODUCT_IDENTITY)
        })
        .ok_or(BuildError::MissingProduct)
}

fn publish_bundle_artifact(
    bundle: &Path,
    kind: StandardLibraryArtifactKind,
    path: String,
    bytes: &[u8],
) -> Result<StandardLibraryArtifact, BuildError> {
    write_bundle_artifact(bundle, &path, bytes)?;

    StandardLibraryArtifact::try_for_bytes(kind, path, bytes)
        .map_err(|error| BuildError::Manifest(format!("{error:?}")))
}

pub(in crate::standard_library) fn write_bundle_artifact(
    bundle: &Path,
    path: &str,
    bytes: &[u8],
) -> Result<(), BuildError> {
    let destination = path
        .split('/')
        .fold(bundle.to_path_buf(), |path, component| path.join(component));

    let parent = destination
        .parent()
        .ok_or_else(|| BuildError::InvalidArtifactPath(destination.clone()))?;

    fs::create_dir_all(parent).map_err(|error| BuildError::write(parent, error))?;

    fs::write(&destination, bytes).map_err(|error| BuildError::write(&destination, error))
}

#[cfg(test)]
mod tests {
    use std::fs;

    use bray_standard_library::STANDARD_LIBRARY_MANIFEST_FILE_NAME;
    use bray_target::NativeTarget;

    use super::{
        BuildError, compare_bundles, native_test_options, platform_abi_archive_name, standard_library_archive_name,
    };

    #[test]
    fn native_test_parts_target_and_profile_output_are_explicit() {
        let mut arguments = [
            "--part".to_owned(),
            "api".to_owned(),
            "--target".to_owned(),
            "x86_64-apple-darwin".to_owned(),
            "--profile-output".to_owned(),
            "profiles/native".to_owned(),
            "--part".to_owned(),
            "outcomes".to_owned(),
        ]
        .into_iter();

        let options = native_test_options(&mut arguments)
            .unwrap_or_else(|error| panic!("native test options must parse: {error}"));

        let output = options
            .profile_output
            .unwrap_or_else(|| panic!("native profile output must be retained"));

        assert_eq!(
            options.parts,
            [
                super::super::super::native::TestPart::Api,
                super::super::super::native::TestPart::Outcomes,
            ]
        );

        assert_eq!(options.target, Some(NativeTarget::X86_64MacOs));
        assert!(output.is_absolute());
        assert!(output.ends_with("profiles/native"));
        assert!(arguments.next().is_none());

        assert!(matches!(
            native_test_options(&mut ["--unknown".to_owned()].into_iter()),
            Err(BuildError::UnexpectedArgument(argument)) if argument == "--unknown"
        ));

        assert!(matches!(
            native_test_options(
                &mut ["--part".to_owned(), "unknown".to_owned()].into_iter()
            ),
            Err(BuildError::UnexpectedArgument(argument)) if argument == "unknown"
        ));
    }

    #[test]
    fn standard_library_archives_follow_native_library_naming() {
        assert_eq!(
            standard_library_archive_name(NativeTarget::X86_64WindowsMsvc)
                .unwrap_or_else(|error| panic!("Windows archive name must be valid: {error}")),
            "std.lib"
        );

        assert_eq!(
            standard_library_archive_name(NativeTarget::X86_64LinuxGnu)
                .unwrap_or_else(|error| panic!("Linux archive name must be valid: {error}")),
            "libstd.a"
        );

        assert_eq!(
            standard_library_archive_name(NativeTarget::Aarch64MacOs)
                .unwrap_or_else(|error| panic!("macOS archive name must be valid: {error}")),
            "libstd.a"
        );

        assert_eq!(
            platform_abi_archive_name(NativeTarget::X86_64WindowsMsvc, "bray_platform_standard_streams",)
                .unwrap_or_else(|error| panic!("Windows platform archive must be valid: {error}")),
            "bray_platform_standard_streams.lib"
        );

        assert_eq!(
            platform_abi_archive_name(NativeTarget::X86_64LinuxGnu, "bray_platform_filesystem")
                .unwrap_or_else(|error| panic!("Linux platform archive must be valid: {error}")),
            "libbray_platform_filesystem.a"
        );
    }

    #[test]
    fn bundle_comparison_rejects_different_manifest_bytes_before_decoding() {
        let directory = xtask::workspace::temporary_directory();

        let first = directory.path().join("first");
        let second = directory.path().join("second");

        fs::create_dir(&first).unwrap_or_else(|error| panic!("first bundle root must exist: {error}"));

        fs::create_dir(&second).unwrap_or_else(|error| panic!("second bundle root must exist: {error}"));

        fs::write(first.join(STANDARD_LIBRARY_MANIFEST_FILE_NAME), [0])
            .unwrap_or_else(|error| panic!("first manifest must exist: {error}"));

        fs::write(second.join(STANDARD_LIBRARY_MANIFEST_FILE_NAME), [1])
            .unwrap_or_else(|error| panic!("second manifest must exist: {error}"));

        assert!(matches!(
            compare_bundles(&first, &second),
            Err(BuildError::NonReproducibleManifest)
        ));
    }
}
