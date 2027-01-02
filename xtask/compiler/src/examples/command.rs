use std::path::Path;
use std::process::ExitCode;

use super::example::Example;
use crate::installation::{Installation, run_checks};

const USAGE: &str = "usage: cargo xtask examples [<name>]";

pub(crate) fn run(mut arguments: impl Iterator<Item = String>) -> ExitCode {
    let name = arguments.next();

    match xtask::command::reject_trailing_argument(arguments).and_then(|()| execute(name.as_deref())) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}\n{USAGE}");

            ExitCode::FAILURE
        }
    }
}

fn execute(name: Option<&str>) -> Result<(), String> {
    let root = xtask::workspace::root()?;
    let mut examples = read_examples(&root.join("examples"))?;

    if let Some(name) = name {
        examples.retain(|example| example.name == name);

        if examples.is_empty() {
            return Err(format!("there is no example called {name}"));
        }
    }

    let installation = Installation::create(&root)?;

    let failures = xtask::progress::run(&format!("Running {} examples", examples.len()), || {
        run_checks(
            &examples,
            &xtask::workspace::cargo_target(&root).join("examples"),
            |example| &example.name,
            |example, directory| example.run(&installation, directory),
        )
    })?;

    if failures.is_empty() {
        Ok(())
    } else {
        Err(format!("{}\n\n{} examples are wrong", failures.join("\n\n"), failures.len()))
    }
}

/// Reads the examples in the order of their names.
fn read_examples(directory: &Path) -> Result<Vec<Example>, String> {
    let mut folders = super::example::entries(directory)?;

    folders.retain(|path| path.is_dir());
    folders.sort_unstable();

    folders.into_iter().map(Example::read).collect()
}
