use std::path::Path;
use std::process::Command;

use bray_target::NativeTarget;

use super::corpus::WORKLOADS;

/// Checks that the program of every workload still compiles with the standard library.
///
/// Only the nightly run measures the workloads. This check finds an outdated program with the change that breaks it.
pub(crate) fn check_programs(root: &Path, target: NativeTarget, standard_library: &Path) -> Result<(), String> {
    let compiler = crate::native_toolchain::compiler_executable("brayc");

    let directory = xtask::workspace::test_directory("bray-performance-programs-")
        .map_err(|error| format!("could not create a directory for the performance programs: {error}"))?;

    for workload in WORKLOADS {
        let source = directory.path().join(workload.id).with_extension("bray");

        std::fs::write(&source, workload.source)
            .map_err(|error| format!("could not write the program of {}: {error}", workload.id))?;

        let output = Command::new(&compiler)
            .current_dir(root)
            .args([
                "check",
                "--accept-trusted-code",
                "--target",
                target.as_str(),
            ])
            .arg("--standard-library-root")
            .arg(standard_library)
            .arg(&source)
            .output()
            .map_err(|error| format!("could not check the program of {}: {error}", workload.id))?;

        if !output.status.success() {
            let action = format!("checking the performance program {}", workload.id);

            return Err(xtask::command::failure(&action, &output));
        }
    }

    Ok(())
}
