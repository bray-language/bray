use std::fs;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicUsize, Ordering};

use bray_target::NativeTarget;

use super::check::{Check, Installation, TIMEOUT};
use super::lesson::Lesson;
use super::project::Project;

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
    let projects = directory.join("projects");

    if projects.exists() {
        fs::remove_dir_all(&projects).map_err(|error| xtask::workspace::io_error("remove", &projects, error))?;
    }

    fs::create_dir_all(&projects).map_err(|error| xtask::workspace::io_error("create", &projects, error))?;

    let installation = install(&root, directory.join("toolchain"))?;

    let mut guide = Guide {
        pages: root.join("docs/guides"),
        projects: &projects,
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
        Ok::<_, String>(run_checks(&checks, &installation, &projects))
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

fn install(root: &Path, toolchain: PathBuf) -> Result<Installation, String> {
    let target = NativeTarget::current().ok_or("the programs of the guides need a supported native host")?;

    crate::native_toolchain::build_compiler(root)?;

    let (runtime, standard_library) = crate::native_toolchain::prepare_bundles(root, target)?;

    crate::native_toolchain::assemble_from_bundles(target, &runtime.metadata, &standard_library, &toolchain)?;

    Ok(Installation {
        bray: crate::native_toolchain::compiler_executable("bray"),
        toolchain,
    })
}

/// Runs the checks in parallel, each in a directory of its own, and returns the failures in the order of the pages.
fn run_checks(checks: &[Check], installation: &Installation, projects: &Path) -> Vec<String> {
    let workers = std::thread::available_parallelism().map_or(1, NonZeroUsize::get);
    let next = AtomicUsize::new(0);

    let mut failures = std::thread::scope(|scope| {
        let workers = (0..workers)
            .map(|_| {
                scope.spawn(|| {
                    let mut failures = Vec::new();

                    loop {
                        let index = next.fetch_add(1, Ordering::Relaxed);

                        let Some(check) = checks.get(index) else {
                            return failures;
                        };

                        let directory = projects.join(index.to_string());

                        match check.run(installation, &directory) {
                            // The program of a failed check stays for the reader of the message.
                            Ok(()) => drop(fs::remove_dir_all(&directory)),
                            Err(error) => failures.push((
                                index,
                                format!("{}: {error}\n\nThe project is in {}", check.place, directory.display()),
                            )),
                        }
                    }
                })
            })
            .collect::<Vec<_>>();

        workers
            .into_iter()
            .flat_map(|worker| worker.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic)))
            .collect::<Vec<_>>()
    });

    failures.sort_unstable();

    failures.into_iter().map(|(_, failure)| failure).collect()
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
