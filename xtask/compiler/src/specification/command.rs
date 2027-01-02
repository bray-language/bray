use std::fs;
use std::path::Path;
use std::process::ExitCode;

use super::block::blocks;
use super::check::Example;
use super::context::declarations;
use crate::installation::{Installation, run_checks};

const USAGE: &str = "usage: cargo xtask specification [<page>]";

/// The pages that a reader follows from start to end. `cargo xtask guides` runs their programs.
const GUIDES: &str = "docs/guides";

pub(crate) fn run(mut arguments: impl Iterator<Item = String>) -> ExitCode {
    let page = arguments.next();

    match xtask::command::reject_trailing_argument(arguments).and_then(|()| execute(page.as_deref())) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}\n{USAGE}");

            ExitCode::FAILURE
        }
    }
}

fn execute(page: Option<&str>) -> Result<(), String> {
    let root = xtask::workspace::root()?;
    let directory = xtask::workspace::cargo_target(&root).join("specification");

    let mut pages = Vec::new();

    find_pages(&root, Path::new("docs"), &mut pages)?;

    if let Some(page) = page {
        pages.retain(|(path, _)| path.contains(page));

        if pages.is_empty() {
            return Err(format!("the documentation has no page with {page} in its name"));
        }
    }

    pages.sort_unstable();

    let examples = pages
        .iter()
        .flat_map(|(path, text)| {
            let mut earlier = Vec::new();

            blocks(text)
                .into_iter()
                .map(|block| {
                    let example = Example {
                        place: format!("{path}:{}", block.line),
                        earlier: earlier.clone(),
                        code: block.code,
                    };

                    earlier.extend(declarations(&example.code));

                    example
                })
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>();

    let installation = Installation::create(&root)?;

    let failures = xtask::progress::run(&format!("Checking {} examples", examples.len()), || {
        run_checks(
            &examples,
            &directory,
            |example| &example.place,
            |example, directory| example.check(&installation, directory),
        )
    })?;

    if failures.is_empty() {
        Ok(())
    } else {
        Err(format!("{}\n\n{} examples are wrong", failures.join("\n\n"), failures.len()))
    }
}

/// Finds the pages below `directory` with their paths from the repository root.
fn find_pages(root: &Path, directory: &Path, pages: &mut Vec<(String, String)>) -> Result<(), String> {
    let absolute = root.join(directory);
    let entries = fs::read_dir(&absolute).map_err(|error| xtask::workspace::io_error("read", &absolute, error))?;

    for entry in entries {
        let name = entry
            .map_err(|error| xtask::workspace::io_error("read", &absolute, error))?
            .file_name();

        let path = directory.join(name);
        let absolute = root.join(&path);

        if absolute.is_dir() && path != Path::new(GUIDES) {
            find_pages(root, &path, pages)?;
        } else if path.extension().is_some_and(|extension| extension == "md") {
            let text =
                fs::read_to_string(&absolute).map_err(|error| xtask::workspace::io_error("read", &absolute, error))?;

            pages.push((path.to_string_lossy().replace('\\', "/"), text));
        }
    }

    Ok(())
}
