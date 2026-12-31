use std::hash::Hash;
use std::path::PathBuf;

use bray_base::StableDigestHasher;
use bray_compilation::{Compilation, NativeProductPlan};
use bray_emitter::{BuildFingerprint, ManagedFilesystemDestination, path_digest, path_stamp};
use bray_symbols::{NativeLinkKind, ProductIdentity};

use crate::command::{DriverOptions, DriverProductConfiguration, DriverRuntimeSelection};

/// Returns the managed destination of the selected product.
pub(super) fn product_destination(configuration: &DriverProductConfiguration) -> ManagedFilesystemDestination {
    configuration.managed_output_directory().map_or_else(
        || ManagedFilesystemDestination::at_root(configuration.output_root()),
        |directory| ManagedFilesystemDestination::new(configuration.output_root(), directory.clone()),
    )
}

/// Returns the digest of everything that a build reads and was asked for.
///
/// A build that also writes files outside the managed product has none, and neither has one whose inputs can't be
/// read. Such a build runs, and reports what is wrong.
pub(super) fn build_fingerprint(
    options: &DriverOptions,
    configuration: &DriverProductConfiguration,
    sources: [u8; 32],
    linked: bool,
) -> Option<BuildFingerprint> {
    let writes_only_the_product = options.profile().is_none()
        && configuration.linker_map_output().is_none()
        && configuration.inspections().is_empty();

    if !writes_only_the_product {
        return None;
    }

    // rust-style: allow(discarded-failure-cause, reason = "a build without a fingerprint runs and reports its failures")
    let compiler = std::env::current_exe().ok()?;
    let mut hasher = StableDigestHasher::new();

    env!("CARGO_PKG_VERSION").hash(&mut hasher);
    path_stamp(&compiler).ok()?.hash(&mut hasher);
    compiler.hash(&mut hasher);

    sources.hash(&mut hasher);
    options.compilation().hash(&mut hasher);
    options.package_source_authority().hash(&mut hasher);
    options.accepts_unofficial_toolchain().hash(&mut hasher);
    configuration.hash(&mut hasher);

    for dependency in options.compilation().dependencies() {
        path_digest(dependency.path()).ok()?.hash(&mut hasher);

        if let Some(implementation) = dependency.implementation_path() {
            path_digest(implementation).ok()?.hash(&mut hasher);
        }
    }

    if let Some(root) = options.standard_library_root() {
        root.path().hash(&mut hasher);
        path_stamp(root.path()).ok()?.hash(&mut hasher);
    }

    match configuration.runtime() {
        // The metadata names the digest of every file of the runtime.
        Some(DriverRuntimeSelection::Artifact(metadata)) => path_digest(metadata).ok()?.hash(&mut hasher),
        // The host's environment decides which artifact a profile selects.
        Some(DriverRuntimeSelection::Profile(_)) => return None,
        None => {}
    }

    if linked {
        let linker = bray_tooling::native_linker_inputs(options.compilation().target().native()).ok()?;

        path_stamp(linker.tools()).ok()?.hash(&mut hasher);
        linker.hash(&mut hasher);
    }

    Some(BuildFingerprint::new(hasher.finalize()))
}

/// Returns whether the published product can stand for later builds with the same fingerprint.
pub(super) fn stands_for_later_builds(compilation: &Compilation, native: Option<&NativeProductPlan>) -> bool {
    // Whoever builds again expects to see the same warnings.
    let has_warnings = !compilation.check_diagnostics().is_empty();

    // The linker finds these libraries by name, so the fingerprint doesn't cover them. Those of the operating system
    // are part of the host, but nobody would expect a change of any other library to have no effect.
    let links_other_libraries = native.is_some_and(|native| {
        native
            .native_links()
            .iter()
            .any(|link| matches!(link.kind(), NativeLinkKind::Static | NativeLinkKind::Dynamic))
    });

    !has_warnings && !links_other_libraries
}

/// Returns the public files of the product when an earlier build with this fingerprint published them and they are
/// still intact.
pub(super) fn unchanged_files(
    configuration: &DriverProductConfiguration,
    product: &ProductIdentity,
    fingerprint: BuildFingerprint,
) -> Option<Vec<PathBuf>> {
    // A product that can't be read is built again. The publication then meets the same problem and reports it.
    bray_emitter::unchanged_product_files(product_destination(configuration), product, fingerprint)
        .ok()
        .flatten()
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::path::Path;
    use std::process::ExitCode;

    use bray_diagnostics::DiagnosticKind;
    use bray_testing::TemporaryFile;

    use crate::run::{DriverRunResult, run_result};

    fn build(source: &Path, output: &Path, options: &[&str]) -> DriverRunResult {
        let arguments = ["brayc", "build"].into_iter().chain(options.iter().copied());

        let result = run_result(arguments.map(OsString::from).chain([
            OsString::from("--output"),
            output.as_os_str().to_os_string(),
            source.as_os_str().to_os_string(),
        ]));

        assert_eq!(result.exit_code(), ExitCode::SUCCESS, "{:?}", result.diagnostics());

        result
    }

    #[test]
    fn unchanged_builds_still_warn_about_an_unofficial_toolchain() {
        let source = TemporaryFile::write("library.bray", b"module app;");
        let output = bray_testing::temporary_directory();

        for _ in 0..2 {
            let result = build(source.path(), output.path(), &["--accept-unofficial-toolchain"]);

            bray_testing::assert_goal_state_diagnostic_kind(
                result.diagnostics(),
                DiagnosticKind::UnofficialToolchainAccepted,
            );
        }

        let strict = build(source.path(), output.path(), &[]);

        assert!(strict.diagnostics().is_empty(), "{:?}", strict.diagnostics());
        assert!(strict.sources().is_some(), "a build without the option must compile again");
    }

    #[test]
    fn unchanged_builds_return_the_published_files_without_compiling() {
        let source = TemporaryFile::write("library.bray", b"module app;");
        let output = bray_testing::temporary_directory();

        let first = build(source.path(), output.path(), &[]);
        let second = build(source.path(), output.path(), &[]);

        assert!(first.sources().is_some());
        assert!(second.sources().is_none());

        assert!(!first.published_artifacts().is_empty());
        assert_eq!(first.published_artifacts(), second.published_artifacts());
    }

    #[test]
    fn builds_run_again_when_an_input_or_an_output_changed() {
        let source = TemporaryFile::write("library.bray", b"module app;");
        let output = bray_testing::temporary_directory();

        build(source.path(), output.path(), &[]);

        let release = build(source.path(), output.path(), &["--release"]);

        assert!(release.sources().is_some());

        std::fs::write(source.path(), b"module app;\n").expect("fixture source must be written");

        let edited = build(source.path(), output.path(), &["--release"]);

        assert!(edited.sources().is_some());

        for file in edited.published_artifacts() {
            std::fs::remove_file(file).expect("published file must be removed");
        }

        let restored = build(source.path(), output.path(), &["--release"]);

        assert!(restored.sources().is_some());
        assert!(restored.published_artifacts().iter().all(|file| file.is_file()));

        std::fs::write(&restored.published_artifacts()[0], b"changed").expect("published file must be written");

        let repaired = build(source.path(), output.path(), &["--release"]);

        assert!(repaired.sources().is_some());
        assert!(build(source.path(), output.path(), &["--release"]).sources().is_none());
    }

    #[test]
    fn builds_with_warnings_report_them_every_time() {
        let source = TemporaryFile::write(
            "library.bray",
            b"module app;

func answer() -> i32
{
    let unused = 1;

    return 42;
}
",
        );

        let output = bray_testing::temporary_directory();

        let first = build(source.path(), output.path(), &[]);
        let second = build(source.path(), output.path(), &[]);

        assert!(!first.diagnostics().is_empty());
        assert_eq!(first.diagnostics(), second.diagnostics());
    }

    #[test]
    fn products_that_link_named_libraries_are_always_compiled() {
        let source = TemporaryFile::write("library.bray", b"module app;");

        for (input, compiles) in [
            ("helper=static", true),
            ("helper=dynamic", true),
            ("helper=system", false),
        ] {
            let output = bray_testing::temporary_directory();
            let options = ["--native-link-input", input];

            build(source.path(), output.path(), &options);

            let second = build(source.path(), output.path(), &options);

            assert_eq!(second.sources().is_some(), compiles, "{input}");
        }
    }

    #[test]
    fn requested_inspection_files_are_always_produced() {
        let source = TemporaryFile::write("library.bray", b"module app;");
        let output = bray_testing::temporary_directory();

        for _ in 0..2 {
            let result = build(source.path(), output.path(), &["--inspect", "backend-ir"]);

            assert!(result.sources().is_some());
        }
    }
}
