//! An installed Bray toolchain, and the checks that run its programs in parallel.

use std::fs;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use bray_target::NativeTarget;
use subprocess::Exec;

/// A program that never ends must not block the other checks and hide its own name. The slowest check waits four
/// seconds for its tasks.
pub(crate) const TIMEOUT: Duration = Duration::from_secs(120);

/// The programs that a reader of the documentation has installed.
pub(crate) struct Installation {
    bray: PathBuf,
    toolchain: PathBuf,
}

impl Installation {
    /// Builds the compiler, the runtime and the standard library for this computer.
    pub(crate) fn create(root: &Path) -> Result<Self, String> {
        let toolchain = xtask::workspace::cargo_target(root).join("documentation-toolchain");
        let target = NativeTarget::current().ok_or("the programs in the documentation need a supported native host")?;

        crate::native_toolchain::build_compiler(root)?;

        let (runtime, standard_library) = crate::native_toolchain::prepare_bundles(root, target)?;

        crate::native_toolchain::assemble_from_bundles(target, &runtime.metadata, &standard_library, &toolchain)?;

        Ok(Self {
            bray: crate::native_toolchain::compiler_executable("bray"),
            toolchain,
        })
    }

    pub(crate) fn command(&self, directory: &Path, command: &str) -> Exec {
        Exec::cmd(&self.bray)
            .cwd(directory)
            .arg("--toolchain-root")
            .arg(&self.toolchain)
            .arg(command)
    }
}

/// Runs the checks in parallel, each in a directory of its own below `directory`, and returns the failures in the order
/// of the checks. The directory of a failed check stays for the reader of the message.
pub(crate) fn run_checks<T: Sync>(
    checks: &[T],
    directory: &Path,
    place: impl Fn(&T) -> &str + Sync,
    run: impl Fn(&T, &Path) -> Result<(), String> + Sync,
) -> Result<Vec<String>, String> {
    if directory.exists() {
        fs::remove_dir_all(directory).map_err(|error| xtask::workspace::io_error("remove", directory, error))?;
    }

    let workers = std::thread::available_parallelism().map_or(1, NonZeroUsize::get);
    let next = AtomicUsize::new(0);

    let work = || -> Result<Vec<(usize, String)>, String> {
        let mut failures = Vec::new();

        loop {
            let index = next.fetch_add(1, Ordering::Relaxed);

            let Some(check) = checks.get(index) else {
                return Ok(failures);
            };

            let directory = directory.join(index.to_string());

            fs::create_dir_all(&directory).map_err(|error| xtask::workspace::io_error("create", &directory, error))?;

            match run(check, &directory) {
                Ok(()) => drop(fs::remove_dir_all(&directory)),
                Err(error) => failures.push((
                    index,
                    format!("{}: {error}\n\nThe project is in {}", place(check), directory.display()),
                )),
            }
        }
    };

    let mut failures = std::thread::scope(|scope| {
        let workers = (0..workers).map(|_| scope.spawn(work)).collect::<Vec<_>>();

        workers
            .into_iter()
            .map(|worker| worker.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic)))
            .collect::<Result<Vec<_>, _>>()
    })?
    .concat();

    failures.sort_unstable();

    Ok(failures.into_iter().map(|(_, failure)| failure).collect())
}
