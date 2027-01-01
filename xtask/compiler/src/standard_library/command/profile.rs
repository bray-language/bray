use std::fs;
use std::path::Path;

use bray_compilation::CompilationProfileReport;
use bray_symbols::PackageIdentity;
use bray_target::TargetIdentity;

use super::error::BuildError;

/// The profile of each compiled package for each target.
pub(super) type CompilerProfiles = Vec<(PackageIdentity, TargetIdentity, CompilationProfileReport)>;

pub(super) fn write_compiler_profiles(output: &Path, profiles: &CompilerProfiles) -> Result<(), BuildError> {
    fs::create_dir_all(output)
        .map_err(|error| BuildError::CompilerProfile(format!("could not create {}: {error}", output.display())))?;

    for (package, target, profile) in profiles {
        let path = output.join(format!(
            "{}-library-{}-standard-library-build.json",
            package.as_str(),
            target.as_str()
        ));

        xtask::json::write_compact(&path, profile).map_err(BuildError::CompilerProfile)?;
    }

    Ok(())
}
