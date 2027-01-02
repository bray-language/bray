use std::fs;
use std::path::{Path, PathBuf};

use super::readme::{Step, read_steps};
use crate::installation::{Installation, TIMEOUT};

/// The exit code of a Bray program that panics.
const PANIC: i32 = 101;

/// A folder in `examples/`, and the commands that its README shows.
pub(super) struct Example {
    pub(super) name: String,
    root: PathBuf,
    steps: Vec<Step>,
}

impl Example {
    pub(super) fn read(root: PathBuf) -> Result<Self, String> {
        let name = root
            .file_name()
            .expect("the folder of an example has a name")
            .to_string_lossy()
            .into_owned();

        let readme = root.join("README.md");
        let text = fs::read_to_string(&readme).map_err(|error| xtask::workspace::io_error("read", &readme, error))?;
        let steps = read_steps(&text).map_err(|error| format!("{}: {error}", readme.display()))?;

        if !steps.iter().any(|step| step.command == "run") {
            return Err(format!("{} doesn't show how to run the program", readme.display()));
        }

        // Without this check, nobody would notice tests that never run.
        if has_tests(&root)? && !steps.iter().any(|step| step.command == "test") {
            return Err(format!("{} doesn't show how to run the tests", readme.display()));
        }

        Ok(Self { name, root, steps })
    }

    /// Runs the commands of the README one after another in a copy of the example. An error describes how the README
    /// differs from Bray.
    pub(super) fn run(&self, installation: &Installation, directory: &Path) -> Result<(), String> {
        let root = directory.join(&self.name);

        copy(&self.root, &root)?;

        for step in &self.steps {
            run_step(step, installation, &root).map_err(|error| format!("README.md:{}: {error}", step.line))?;
        }

        Ok(())
    }
}

fn run_step(step: &Step, installation: &Installation, root: &Path) -> Result<(), String> {
    let command = installation.command(root, &step.command).args(&step.arguments);

    let input = step.input.as_bytes().to_vec();

    let output = xtask::validation_process::output_with_input(command, input, TIMEOUT)
        .map_err(|failure| failure.to_string())?;

    let printed = readable(&output.stdout);
    let messages = readable(&output.stderr);

    // The README can't show an exit code, so a program that explains a mistake may end with any code of its own.
    let succeeds = match step.output {
        Some(_) => output.status.code().is_some_and(|code| code != PANIC),
        None => output.status.success(),
    };

    if !succeeds {
        return Err(format!("the command fails with {}:\n{printed}{messages}", output.status));
    }

    if messages.contains("warning") {
        return Err(format!("the command causes a warning:\n{messages}"));
    }

    match &step.output {
        Some(expected) if printed.trim_end() != readable(expected.as_bytes()).trim_end() => Err(format!(
            "the README says:\n{}\n\nthe program says:\n{}\n\n{messages}",
            expected.trim_end(),
            printed.trim_end()
        )),
        _ => Ok(()),
    }
}

/// Returns an output with the line ends and the path separators that the README files use on every system.
fn readable(output: &[u8]) -> String {
    String::from_utf8_lossy(output).replace("\r\n", "\n").replace('\\', "/")
}

/// Copies an example without the products of earlier builds.
fn copy(source: &Path, destination: &Path) -> Result<(), String> {
    fs::create_dir_all(destination).map_err(|error| xtask::workspace::io_error("create", destination, error))?;

    for path in entries(source)? {
        let name = path.file_name().expect("an entry of a folder has a name");
        let target = destination.join(name);

        if !path.is_dir() {
            fs::copy(&path, &target).map_err(|error| xtask::workspace::io_error("copy", &path, error))?;
        } else if name != "build" {
            copy(&path, &target)?;
        }
    }

    Ok(())
}

fn has_tests(folder: &Path) -> Result<bool, String> {
    for path in entries(folder)? {
        if path.is_dir() && (path.ends_with("tests") || has_tests(&path)?) {
            return Ok(true);
        }
    }

    Ok(false)
}

pub(super) fn entries(folder: &Path) -> Result<Vec<PathBuf>, String> {
    fs::read_dir(folder)
        .and_then(|entries| entries.map(|entry| entry.map(|entry| entry.path())).collect())
        .map_err(|error| xtask::workspace::io_error("read", folder, error))
}
