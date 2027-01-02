use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use super::check::Check;
use super::lesson::Lesson;
use super::project::Project;
use crate::installation::{Installation, TIMEOUT, run_checks};

const USAGE: &str = "usage: cargo xtask guides [<page>]";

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
    let directory = xtask::workspace::cargo_target(&root).join("guides");
    let templates = directory.join("new-projects");

    if templates.exists() {
        fs::remove_dir_all(&templates).map_err(|error| xtask::workspace::io_error("remove", &templates, error))?;
    }

    fs::create_dir_all(&templates).map_err(|error| xtask::workspace::io_error("create", &templates, error))?;

    let installation = Installation::create(&root)?;

    let mut guide = Guide {
        pages: root.join("docs/guides"),
        projects: &templates,
        installation: &installation,
        checks: Vec::new(),
    };

    super::learn_bray::follow(&mut guide)?;
    super::rust_developers::follow(&mut guide)?;

    let mut checks = guide.checks;

    if let Some(page) = page {
        checks.retain(|check| check.place.contains(page));

        if checks.is_empty() {
            return Err(format!("no guide has a page with {page} in its name"));
        }
    }

    let failures = xtask::progress::run(&format!("Checking {} steps of the guides", checks.len()), || {
        run_checks(
            &checks,
            &directory.join("projects"),
            |check| &check.place,
            |check, directory| check.run(&installation, directory),
        )
    })?;

    if failures.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "{}\n\n{} steps of the guides are wrong",
            failures.join("\n\n"),
            failures.len()
        ))
    }
}

/// A guide that is being followed from page to page.
pub(super) struct Guide<'a> {
    pages: PathBuf,
    projects: &'a Path,
    installation: &'a Installation,
    checks: Vec<Check>,
}

impl Guide<'_> {
    /// Creates a project as the reader does, with `bray init`.
    pub(super) fn new_project(&self, name: &str) -> Result<Project, String> {
        let command = self.installation.command(self.projects, "init").arg(name);

        xtask::validation_process::success(command, TIMEOUT).map_err(|failure| failure.to_string())?;

        Project::read(self.projects, name)
    }

    /// Follows a page and returns what the lesson leaves for later pages.
    pub(super) fn follow<T>(
        &mut self,
        page: &str,
        steps: impl FnOnce(&mut Lesson) -> Result<T, String>,
    ) -> Result<T, String> {
        let path = self.pages.join(page);
        let text = fs::read_to_string(&path).map_err(|error| xtask::workspace::io_error("read", &path, error))?;
        let mut lesson = Lesson::new(page, &text);
        let result = steps(&mut lesson).map_err(|error| format!("{}: {error}", lesson.place()))?;

        self.checks.extend(lesson.finish()?);

        Ok(result)
    }
}
