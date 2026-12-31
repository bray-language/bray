use std::path::{Path, PathBuf};
use std::process::ExitCode;

use bray_standard_library::{STANDARD_LIBRARY_MANIFEST_FILE_NAME, ToolchainSigningKey};

const USAGE: &str = "usage: cargo xtask toolchain <public-key | sign <toolchain>>";
const SIGNING_KEY_VARIABLE: &str = "BRAY_TOOLCHAIN_SIGNING_KEY";

pub(crate) fn run(arguments: impl Iterator<Item = String>) -> ExitCode {
    match execute(arguments) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");

            ExitCode::FAILURE
        }
    }
}

fn execute(mut arguments: impl Iterator<Item = String>) -> Result<(), String> {
    let toolchain = match (arguments.next().as_deref(), arguments.next()) {
        (Some("public-key"), None) => None,
        (Some("sign"), Some(toolchain)) => Some(PathBuf::from(toolchain)),
        _ => return Err(USAGE.to_owned()),
    };

    if let Some(argument) = arguments.next() {
        return Err(format!("unexpected argument: {argument}\n{USAGE}"));
    }

    // An argument would be visible in the process list.
    let key = std::env::var(SIGNING_KEY_VARIABLE)
        .map_err(|error| format!("could not read {SIGNING_KEY_VARIABLE}: {error}"))?;

    let key = ToolchainSigningKey::from_hex(&key)
        .ok_or_else(|| format!("{SIGNING_KEY_VARIABLE} must have 64 lowercase hexadecimal digits"))?;

    let Some(toolchain) = toolchain else {
        println!("{}", key.public_key_hex());

        return Ok(());
    };

    for path in sign(&toolchain, &key)? {
        println!("signed {}", path.display());
    }

    Ok(())
}

/// Signs the standard library manifest and the metadata of every runtime in an installed toolchain.
fn sign(toolchain: &Path, key: &ToolchainSigningKey) -> Result<Vec<PathBuf>, String> {
    let library = toolchain.join("lib").join("bray");
    let runtimes = library.join("runtime");

    let mut paths = std::fs::read_dir(&runtimes)
        .and_then(|entries| {
            entries
                .map(|entry| entry.map(|entry| entry.path()))
                .collect::<Result<Vec<_>, _>>()
        })
        .map_err(|error| format!("could not read {}: {error}", runtimes.display()))?;

    // The build of a runtime leaves a lock file beside its directory.
    paths.retain(|path| path.is_dir());

    for path in &mut paths {
        path.push("bray-runtime.brayrt");
    }

    if paths.is_empty() {
        return Err(format!("{} contains no runtime", runtimes.display()));
    }

    paths.sort();
    paths.insert(0, library.join("standard-library").join(STANDARD_LIBRARY_MANIFEST_FILE_NAME));

    for path in &paths {
        key.sign(path)
            .map_err(|error| format!("could not sign {}: {error}", path.display()))?;
    }

    Ok(paths)
}

#[cfg(test)]
mod tests {
    use bray_standard_library::ToolchainSigningKey;

    use super::sign;

    #[test]
    fn signing_covers_the_standard_library_and_every_runtime() {
        let toolchain = xtask::workspace::temporary_directory();
        let library = toolchain.path().join("lib/bray");
        let key = ToolchainSigningKey::from_hex(&"1".repeat(64)).expect("the test key must decode");

        let files = [
            library.join("standard-library/manifest.json"),
            library.join("runtime/first/bray-runtime.brayrt"),
            library.join("runtime/second/bray-runtime.brayrt"),
        ];

        for file in &files {
            std::fs::create_dir_all(file.parent().expect("the file has a directory"))
                .expect("the directory must be created");

            std::fs::write(file, b"contents").expect("the file must be written");
        }

        std::fs::write(library.join("runtime/first.lock"), b"").expect("the lock file must be written");

        assert_eq!(sign(toolchain.path(), &key).as_deref(), Ok(&files[..]));

        for file in &files {
            assert_eq!(key.public_key().verify(file, b"contents"), Ok(()));
        }
    }

    #[test]
    fn a_toolchain_without_a_runtime_is_not_signed() {
        let toolchain = xtask::workspace::temporary_directory();
        let key = ToolchainSigningKey::from_hex(&"1".repeat(64)).expect("the test key must decode");

        std::fs::create_dir_all(toolchain.path().join("lib/bray/runtime")).expect("the directory must be created");

        assert!(sign(toolchain.path(), &key).is_err());
    }
}
