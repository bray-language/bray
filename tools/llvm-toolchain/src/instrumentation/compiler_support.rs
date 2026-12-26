use std::ffi::{OsStr, OsString};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use super::build::{InstrumentationError, publish, run, standard_output, tool};

/// Compiler-rt sources that the LLVM build leaves out of the library for macOS.
const EXCLUDED_SOURCES: [&str; 6] = [
    "apple_versioning.c",
    "atomic.c",
    "chkstk.S",
    "crtbegin.c",
    "crtend.c",
    "trampoline_setup.c",
];

/// The oldest macOS version that the LLVM package builds its own library for.
const TARGET: &str = "x86_64-apple-macosx11.0";

/// Adds the functions that generated code calls on x86-64 to the library for macOS. The LLVM package for ARM Macs has
/// them only for ARM.
pub(super) fn install(toolchain: &Path, source: &Path, build: &Path) -> Result<(), InstrumentationError> {
    let resources = standard_output(Command::new(tool(toolchain, "clang")).arg("-print-resource-dir"), "clang")?;

    let library = Path::new(resources.trim()).join("lib/darwin/libclang_rt.osx.a");
    let objects = build.join("compiler-support");
    let host_archive = build.join("compiler-support-arm64.a");
    let target_archive = build.join("compiler-support-x86_64.a");
    let output = build.join("compiler-support.a");

    fs::create_dir(&objects).map_err(|error| InstrumentationError::io("create", &objects, error))?;

    // LLVM's own build passes no macro for 16-bit floats either. Without it, these functions take such a value in an
    // integer register, as generated code for x86-64 macOS does.
    run(
        Command::new(tool(toolchain, "clang"))
            .current_dir(&objects)
            .arg(format!("--target={TARGET}"))
            .args([
                "-O3",
                "-fPIC",
                "-fvisibility=hidden",
                "-DVISIBILITY_HIDDEN",
                "-fomit-frame-pointer",
                "-c",
            ])
            .args(sources(&source.join("compiler-rt/lib/builtins"))?),
        "clang",
    )?;

    run(
        Command::new(tool(toolchain, "llvm-ar"))
            .arg("rcsD")
            .arg(&target_archive)
            .args(files(&objects)?),
        "llvm-ar",
    )?;

    // A repeated installation finds a library that already has both architectures.
    run(
        Command::new(tool(toolchain, "llvm-lipo"))
            .arg(&library)
            .args(["-thin", "arm64", "-output"])
            .arg(&host_archive),
        "llvm-lipo",
    )?;

    run(
        Command::new(tool(toolchain, "llvm-lipo"))
            .arg("-create")
            .args([&host_archive, &target_archive])
            .arg("-output")
            .arg(&output),
        "llvm-lipo",
    )?;

    publish(&output, &library)
}

/// Lists the sources for x86-64. A source of the architecture replaces the general one with the same name.
fn sources(builtins: &Path) -> Result<Vec<PathBuf>, InstrumentationError> {
    let mut sources = files(&builtins.join("x86_64"))?;

    sources.retain(|source| is_included(source));

    let replaced = sources
        .iter()
        .filter_map(|source| source.file_stem().map(OsStr::to_os_string))
        .collect::<Vec<OsString>>();

    sources.push(builtins.join("cpu_model/x86.c"));

    sources.extend(files(builtins)?.into_iter().filter(|source| {
        source.extension() == Some(OsStr::new("c"))
            && is_included(source)
            && !source.file_stem().is_some_and(|stem| replaced.iter().any(|name| name == stem))
    }));

    Ok(sources)
}

fn is_included(source: &Path) -> bool {
    !source
        .file_name()
        .is_some_and(|name| EXCLUDED_SOURCES.iter().any(|excluded| name == *excluded))
}

/// Lists the files of a directory in a stable order.
fn files(directory: &Path) -> Result<Vec<PathBuf>, InstrumentationError> {
    let mut files = fs::read_dir(directory)
        .and_then(|entries| {
            entries
                .map(|entry| entry.map(|entry| entry.path()))
                .collect::<Result<Vec<_>, _>>()
        })
        .map_err(|error| InstrumentationError::io("read", directory, error))?;

    files.retain(|path| path.is_file());
    files.sort();

    Ok(files)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::sources;

    #[test]
    fn architecture_sources_replace_general_ones() {
        let directory = crate::test_support::temporary_directory();
        let builtins = directory.path();

        for name in ["x86_64", "cpu_model"] {
            fs::create_dir(builtins.join(name)).unwrap_or_else(|error| panic!("{name} must be created: {error}"));
        }

        for name in [
            "atomic.c",
            "divti3.c",
            "floatundidf.c",
            "int_lib.h",
            "x86_64/chkstk.S",
            "x86_64/floatundidf.S",
        ] {
            fs::write(builtins.join(name), "").unwrap_or_else(|error| panic!("{name} must be written: {error}"));
        }

        let sources = sources(builtins).unwrap_or_else(|error| panic!("sources must be listed: {error}"));

        assert_eq!(
            sources,
            ["x86_64/floatundidf.S", "cpu_model/x86.c", "divti3.c"].map(|name| builtins.join(name))
        );
    }
}
