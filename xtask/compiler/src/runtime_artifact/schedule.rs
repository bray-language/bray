//! Runs threaded Bray programs under a controller that decides which thread runs next.
//!
//! The program, the standard library, and the runtime reach the linker as bitcode. A product links the last two as
//! machine code, so this test compiles them to bitcode itself. Every atomic operation and thread operation in the
//! bitcode calls the controller, so a seed selects one exact order.

use std::fs;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use bray_base::Cancellation;
use bray_compilation::{CompilationOptions, CompilationRequest, SelectedTarget, WorkerBudget};
use bray_diagnostics::DiagnosticLlvmToolRole;
use bray_emitter::{ArtifactKind, LinkStaging, resolve_published_artifact};
use bray_linker::{
    ExternalToolFailure, ExternalToolHost, ExternalToolInvocation, ExternalToolOutput, ExternalToolResponseFile,
    LinkSearchPath, LinkSearchPathKind, NativeExternalToolHost,
};
use bray_source::{SourceIdentity, SourceInput, SourceVersion};
use bray_symbols::{NativeLinkRequirement, PackageIdentity, ProductIdentity, ProductKind};
use bray_target::NativeTarget;
use bray_tooling::{llvm_tool_path, load_llvm_compilation};
use inkwell::AtomicOrdering;
use inkwell::context::Context;
use inkwell::module::Module;
use inkwell::values::{InstructionOpcode, InstructionValue};
use subprocess::Exec;

use super::command::{CommandError, Package};
use super::execution::c_fixture_library;
use super::smoke::standard_library;

const CONTROLLER: &str = include_str!("../../../fixtures/thread-schedule.c");
const SEEDS: usize = 200;

const PROGRAM: &str = include_str!("../../../fixtures/native-execution/thread-schedules.bray");
const PROGRAM_NAME: &str = "thread-schedules";

/// System functions that the controller replaces on the targets that have them.
const SYSTEM_FUNCTIONS: [&str; 15] = [
    "WaitOnAddress",
    "WakeByAddressAll",
    "WakeByAddressSingle",
    "_beginthreadex",
    "WaitForSingleObject",
    "SwitchToThread",
    "pthread_create",
    "pthread_join",
    "pthread_detach",
    "sched_yield",
    "syscall",
    "os_sync_wait_on_address",
    "os_sync_wait_on_address_with_timeout",
    "os_sync_wake_by_address_any",
    "os_sync_wake_by_address_all",
];

pub(super) fn smoke_test(runtime: &Package, target: NativeTarget, directory: &Path) -> Result<(), CommandError> {
    let objects = runtime
        .metadata
        .parent()
        .expect("runtime package has an artifact directory")
        .join("native");

    let host = Arc::new(ControlledLinkHost {
        native: NativeExternalToolHost::default(),
        runtime: std::path::absolute(&objects).map_err(|error| CommandError::read(&objects, error))?,
        directory: directory.to_path_buf(),
        archives: controlled_archives(target, directory)?,
    });

    let controller = c_fixture_library("bray_thread_schedule", CONTROLLER, target, directory)?;

    let executable = build(runtime, target, directory, controller, host)?;

    // A controlled program uses one processor, so several seeds can run at once.
    let workers = std::thread::available_parallelism().map_or(1, NonZeroUsize::get);

    let failures = std::thread::scope(|scope| {
        let workers = (0..workers)
            .map(|first| {
                let executable = &executable;

                scope.spawn(move || {
                    (first..SEEDS)
                        .step_by(workers)
                        .find_map(|seed| run(executable, seed).err().map(|error| (seed, error)))
                })
            })
            .collect::<Vec<_>>();

        workers
            .into_iter()
            .map(|worker| worker.join().expect("seed worker must not panic"))
            .collect::<Vec<_>>()
    });

    match failures.into_iter().flatten().min_by_key(|(seed, _)| *seed) {
        Some((seed, error)) => Err(CommandError::EntrySmoke(format!(
            "{PROGRAM_NAME} failed with seed {seed}: {error}"
        ))),
        None => Ok(()),
    }
}

fn run(executable: &Path, seed: usize) -> Result<(), Box<xtask::validation_process::Failure>> {
    xtask::validation_process::success(
        Exec::cmd(executable).env("BRAY_THREAD_SEED", seed.to_string()),
        xtask::validation_process::TIMEOUT,
    )
    .map(|_| ())
}

fn build(
    runtime: &Package,
    target: NativeTarget,
    directory: &Path,
    controller: NativeLinkRequirement,
    host: Arc<ControlledLinkHost>,
) -> Result<PathBuf, CommandError> {
    let package = PackageIdentity::try_new("bray.runtime.schedule.smoke").expect("fixture package identity is valid");

    let product = ProductIdentity::try_new(package.clone(), PROGRAM_NAME).expect("fixture product identity is valid");

    let request = CompilationRequest::with_options(
        package,
        vec![SourceInput::virtual_text(
            SourceIdentity::new(0),
            PROGRAM_NAME,
            SourceVersion::new(0),
            PROGRAM,
        )],
        CompilationOptions::new(
            WorkerBudget::default(),
            ProductKind::Executable,
            SelectedTarget::for_native(target),
        )
        .with_native_link_inputs([controller]),
    )
    .with_standard_library_root(standard_library(target)?);

    let compilation = load_llvm_compilation(request)
        .map_err(|error| CommandError::EntrySmoke(format!("could not load {PROGRAM_NAME}: {error:?}")))?;

    let output = directory.join(PROGRAM_NAME);

    crate::native_product::emit_executable_through(
        host,
        &compilation,
        product.clone(),
        target,
        &runtime.metadata,
        &output,
        [
            LinkSearchPath::try_new(LinkSearchPathKind::Library, directory)
                .expect("native smoke directory is a valid link search path"),
        ],
    )
    .map_err(CommandError::EntrySmoke)?;

    let destination = crate::native_product::managed_destination(&output).map_err(CommandError::EntrySmoke)?;

    resolve_published_artifact(destination, &product, ArtifactKind::Executable, 0)
        .map(|artifact| artifact.path().to_path_buf())
        .map_err(|error| CommandError::EntrySmoke(format!("could not resolve {PROGRAM_NAME}: {error:?}")))
}

/// Compiles the runtime and the standard library to bitcode and packs it into archives whose code calls the controller.
fn controlled_archives(target: NativeTarget, directory: &Path) -> Result<[PathBuf; 2], CommandError> {
    let root = xtask::workspace::root().map_err(CommandError::Workspace)?;

    let runtime = super::bootstrap::compile_bitcode(&root, target, &directory.join("controlled-runtime"))
        .map_err(CommandError::Bootstrap)?;

    let library =
        crate::standard_library::compile_bitcode(&root.join("library"), target, &directory.join("controlled-library"))
            .map_err(CommandError::EntrySmoke)?;

    Ok([
        controlled_archive(&runtime, directory, "controlled-runtime.a")?,
        controlled_archive(&library, directory, "controlled-library.a")?,
    ])
}

fn controlled_archive(units: &[PathBuf], directory: &Path, name: &str) -> Result<PathBuf, CommandError> {
    let members = units
        .iter()
        .map(|unit| {
            call_controller(unit, unit);

            fs::read(unit).map_err(|error| CommandError::read(unit, error))
        })
        .collect::<Result<Vec<_>, _>>()?;

    let archiver =
        llvm_tool_path(DiagnosticLlvmToolRole::Archiver).map_err(CommandError::NativeCompilerToolUnavailable)?;

    let archive = directory.join(name);

    let bytes =
        crate::native_archive::archive_bytes(&archiver, &members, "bc").map_err(CommandError::RuntimeArchiver)?;

    fs::write(&archive, bytes).map_err(|error| CommandError::write(&archive, error))?;

    Ok(archive)
}

/// Makes every atomic operation and thread operation of one module call the controller.
fn call_controller(input: &Path, output: &Path) {
    let context = Context::create();

    let module = Module::parse_bitcode_from_path(input, &context).expect("compiler-produced bitcode can be read");

    let builder = context.create_builder();

    let step = module.add_function("bray_thread_step", context.void_type().fn_type(&[], false), None);

    let operations = module
        .get_functions()
        .flat_map(|function| function.get_basic_block_iter())
        .flat_map(|block| block.get_instructions())
        .filter(|instruction| is_atomic(*instruction))
        .collect::<Vec<_>>();

    for operation in operations {
        builder.position_before(&operation);

        builder
            .build_call(step, &[], "")
            .expect("a call can precede an atomic operation");
    }

    for name in SYSTEM_FUNCTIONS {
        if let Some(function) = module.get_function(name) {
            function.as_global_value().set_name(&format!("bray_thread_{name}"));
        }
    }

    for hint in ["llvm.x86.sse2.pause", "llvm.aarch64.hint"] {
        if let Some(function) = module.get_function(hint) {
            function.replace_all_uses_with(module.add_function("bray_thread_spin", function.get_type(), None));
        }
    }

    assert!(
        module.write_bitcode_to_path(output),
        "controlled bitcode can be written to {}",
        output.display()
    );
}

fn is_atomic(instruction: InstructionValue<'_>) -> bool {
    match instruction.get_opcode() {
        InstructionOpcode::AtomicRMW | InstructionOpcode::AtomicCmpXchg => true,
        InstructionOpcode::Load | InstructionOpcode::Store => instruction
            .get_atomic_ordering()
            .is_ok_and(|ordering| ordering != AtomicOrdering::NotAtomic),
        _ => false,
    }
}

/// Links a program with the controller and with bitcode that calls it.
struct ControlledLinkHost {
    native: NativeExternalToolHost,
    /// The directory of the runtime's own objects, for targets that link them one by one.
    runtime: PathBuf,
    directory: PathBuf,
    /// The archives that take the place of the runtime and of the standard library, in this order.
    archives: [PathBuf; 2],
}

impl ControlledLinkHost {
    /// Returns the arguments of a link with the controlled archives in place of the usual inputs.
    fn arguments(&self, usual: &[u8]) -> Vec<u8> {
        let contents = str::from_utf8(usual).expect("linker arguments are UTF-8");
        let mut arguments = Vec::new();
        let mut runtime = None;
        let mut replaces_library = false;

        for (index, line) in contents.lines().enumerate() {
            let path = PathBuf::from(line.trim_matches('"').replace(r"\\", r"\"));

            if path.starts_with(&self.runtime) || is_staged(&path, LinkStaging::RUNTIME_OBJECT_ARCHIVE) {
                runtime = Some(controlled_runtime(line, &self.archives[0]));
                continue;
            }

            if is_library_object(&path) {
                replaces_library = true;
                continue;
            }

            if path.extension().is_some_and(|extension| extension == "bc") {
                let output = self.directory.join(format!("program-unit-{index}.bc"));

                call_controller(&path, &output);
                arguments.push(argument(&output));
            } else {
                arguments.push(line.to_owned());
            }
        }

        let runtime = runtime.expect("a program that links the usual runtime runs outside the controller");

        assert!(
            replaces_library,
            "a program that links the usual standard library runs outside the controller"
        );

        arguments.extend([runtime, argument(&self.archives[1])]);

        arguments.join("\n").into_bytes()
    }
}

/// Returns whether a link input holds objects of the standard library, packed or one by one.
fn is_library_object(path: &Path) -> bool {
    is_staged(path, LinkStaging::PACKAGE_OBJECT_ARCHIVE)
        || is_staged(path, LinkStaging::IMPORTED_UNIT)
            && path.extension().is_some_and(|extension| extension == "o" || extension == "obj")
}

/// Returns whether a file has a name that link staging derives from the given stem.
fn is_staged(path: &Path, stem: &str) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.strip_prefix("lib").unwrap_or(name).starts_with(stem))
}

/// Returns the argument that links the controlled runtime in place of a usual input. On Windows, the runtime names the
/// platform functions it brings along only in linker directives. The linker reads those from the files it loads, so it
/// must load every file of the runtime, as it does for the usual input.
fn controlled_runtime(usual: &str, archive: &Path) -> String {
    const WHOLE: &str = "/wholearchive:";

    if usual.trim_start_matches('"').starts_with(WHOLE) {
        argument(Path::new(&format!("{WHOLE}{}", archive.display())))
    } else {
        argument(archive)
    }
}

fn argument(path: &Path) -> String {
    format!("\"{}\"", path.display().to_string().replace('\\', r"\\"))
}

impl ExternalToolHost for ControlledLinkHost {
    fn run(
        &self,
        invocation: &ExternalToolInvocation,
        cancellation: &dyn Cancellation,
    ) -> Result<ExternalToolOutput, ExternalToolFailure> {
        let response_files = invocation.response_files().iter().map(|file| {
            ExternalToolResponseFile::try_new(file.path(), self.arguments(file.contents()))
                .expect("the response file keeps its path")
        });

        let controlled = ExternalToolInvocation::try_new(
            invocation.program(),
            invocation.arguments().iter().cloned(),
            invocation.environment().iter().cloned(),
            invocation.current_directory().map(Path::to_path_buf),
            response_files,
        )
        .expect("the controlled link keeps a valid invocation");

        let controlled = match invocation.standard_input() {
            Some(input) => controlled.with_standard_input(self.arguments(input)),
            None => controlled,
        };

        self.native.run(&controlled, cancellation)
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use bray_linker::NativeExternalToolHost;

    use super::ControlledLinkHost;

    #[test]
    fn the_controlled_archives_replace_the_usual_inputs_on_every_naming_scheme() {
        for (inputs, runtime) in [
            (
                [
                    "staging/libruntime-objects.a",
                    "staging/libpackage-objects-0.a",
                ],
                "controlled-runtime.a",
            ),
            (
                [
                    "/wholearchive:staging/runtime-objects.lib",
                    "/wholearchive:staging/package-objects-0.lib",
                ],
                "/wholearchive:controlled-runtime.a",
            ),
            (["runtime/native/unit.o", "staging/imported-1.o"], "controlled-runtime.a"),
        ] {
            let host = ControlledLinkHost {
                native: NativeExternalToolHost::default(),
                runtime: PathBuf::from("runtime/native"),
                directory: PathBuf::from("staging"),
                archives: ["controlled-runtime.a", "controlled-library.a"].map(PathBuf::from),
            };

            let arguments = format!(
                "\"program.o\"\n\"{}\"\n\"{}\"\n\"staging/libimported-0.a\"",
                inputs[0], inputs[1]
            );

            assert_eq!(
                String::from_utf8_lossy(&host.arguments(arguments.as_bytes())),
                format!("\"program.o\"\n\"staging/libimported-0.a\"\n\"{runtime}\"\n\"controlled-library.a\""),
                "{inputs:?}"
            );
        }
    }
}
