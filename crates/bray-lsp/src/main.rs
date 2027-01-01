#![forbid(unsafe_code)]

use std::io;
use std::path::{Component, Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use bray_compilation::WorkerBudget;
use bray_diagnostics::{
    Diagnostic, DiagnosticArg, DiagnosticBag, DiagnosticIoErrorKind, DiagnosticKind, DiagnosticProjectCommandFailure,
    DiagnosticProjectOperation, DiagnosticProjectSelectionProblem, SeverityKind,
};
use bray_lsp::LanguageServer;
use bray_messages::{DiagnosticRenderer, command_help as help};
use bray_project::ProjectTarget;
use bray_tooling::{
    CommandLineText, MessageCatalogArguments, OutputFormat, ToolchainArguments, clap_styles, default_target,
    load_workspace_graph, write_diagnostics,
};
use clap::Parser;

// Every worker allocates, and an allocator that keeps memory for each thread would hold more after each edit.
#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn main() -> ExitCode {
    let cli = Cli::parse();

    let messages = match cli.messages.into_selection() {
        Ok(messages) => messages,
        Err(diagnostics) => return write_failure(diagnostics, DiagnosticRenderer::english()),
    };

    // The server reports a broken bundle to its client, so startup failures only fall back to English here.
    let renderer = messages.renderer().unwrap_or_default();

    let worker_budget = match cli.cpu_count {
        Some(cpu_count) => match WorkerBudget::new(cpu_count) {
            Ok(worker_budget) => worker_budget,
            Err(error) => return write_failure(error.into_diagnostic_bag(), renderer),
        },
        None => WorkerBudget::default(),
    };

    let workspace_root = match workspace_root(&cli.workspace) {
        Ok(workspace_root) => workspace_root,
        Err(diagnostics) => return write_failure(diagnostics, renderer),
    };

    let source_authority = match cli.toolchain.source_authority() {
        Ok(source_authority) => source_authority,
        Err(diagnostics) => return write_failure(diagnostics, renderer),
    };

    let graph = match load_workspace_graph(&workspace_root, source_authority, default_target(Some(&cli.target))) {
        Ok(graph) => graph,
        Err(diagnostics) => return write_failure(diagnostics, renderer),
    };

    let Some(target) = graph.target_named(cli.target.as_str()).map(ProjectTarget::selection) else {
        return write_failure(
            DiagnosticBag::single(
                Diagnostic::new(DiagnosticKind::ProjectCommandSelectionInvalid, SeverityKind::Error).with_arg(
                    DiagnosticArg::project_selection_problem(DiagnosticProjectSelectionProblem::UnknownTarget(
                        bray_diagnostics::DiagnosticSnippet::of(&cli.target),
                    )),
                ),
            ),
            renderer,
        );
    };

    let standard_library = match cli
        .standard_library_root
        .as_deref()
        .map(|root| cli.toolchain.standard_library_root(root))
        .transpose()
    {
        Ok(standard_library) => standard_library,
        Err(diagnostics) => return write_failure(diagnostics, renderer),
    };

    let server = LanguageServer::new(
        workspace_root,
        Arc::new(graph),
        target,
        standard_library,
        worker_budget,
        messages,
    );

    match server.run(Box::new(io::stdin()), &mut io::stdout().lock()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => write_failure(
            DiagnosticBag::single(
                DiagnosticProjectCommandFailure::HostIo {
                    operation: DiagnosticProjectOperation::LanguageServerProcess,
                    error: DiagnosticIoErrorKind::from(error.kind()),
                }
                .diagnostic(),
            ),
            renderer,
        ),
    }
}

/// Resolves the selected workspace directory once, so that every source path and document URI formed from it is
/// absolute. `..` components are removed lexically, which keeps the logical path that shells and editors show.
fn workspace_root(workspace: &Path) -> Result<PathBuf, DiagnosticBag> {
    let absolute = std::path::absolute(workspace).map_err(|error| {
        DiagnosticBag::single(
            DiagnosticProjectCommandFailure::Io {
                operation: DiagnosticProjectOperation::WorkspacePath,
                path: workspace.to_path_buf(),
                error: DiagnosticIoErrorKind::from(error.kind()),
            }
            .diagnostic(),
        )
    })?;

    let mut root = PathBuf::new();

    for component in absolute.components() {
        match component {
            Component::ParentDir => {
                root.pop();
            }
            Component::CurDir => {}
            component => root.push(component),
        }
    }

    Ok(root)
}

fn write_failure(diagnostics: DiagnosticBag, renderer: DiagnosticRenderer) -> ExitCode {
    let mut stdout = io::stdout().lock();
    let mut stderr = io::stderr().lock();

    let _ = write_diagnostics(&diagnostics, None, renderer, OutputFormat::Text, &mut stdout, &mut stderr);

    ExitCode::FAILURE
}

#[derive(Debug, Parser)]
#[command(
    name = "bray-lsp",
    version = env!("CARGO_PKG_VERSION"),
    about = help::LANGUAGE_SERVER,
    styles = clap_styles()
)]
struct Cli {
    #[arg(long, value_name = "DIRECTORY", default_value = ".", help = help::WORKSPACE)]
    workspace: PathBuf,
    #[arg(long, value_name = "NAME", help = help::LANGUAGE_SERVER_TARGET)]
    target: CommandLineText,
    #[arg(long = "cpu-count", value_name = "N", help = help::CPU_COUNT)]
    cpu_count: Option<usize>,
    #[arg(long = "standard-library-root", value_name = "DIRECTORY", help = help::STANDARD_LIBRARY_ROOT)]
    standard_library_root: Option<PathBuf>,
    #[command(flatten)]
    toolchain: ToolchainArguments,
    #[command(flatten)]
    messages: MessageCatalogArguments,
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use bray_diagnostics::{
        DiagnosticBag, DiagnosticIoErrorKind, DiagnosticProjectCommandFailure, DiagnosticProjectOperation,
    };

    use clap::CommandFactory;

    use super::{Cli, workspace_root};

    #[test]
    fn language_server_help_describes_every_public_argument_and_value() {
        bray_testing::assert_complete_command_help(&mut Cli::command());
    }

    #[test]
    fn an_unresolvable_workspace_root_fails_with_a_workspace_path_diagnostic() {
        let error = std::path::absolute(Path::new("")).expect_err("an empty path has no absolute form");

        assert_eq!(
            workspace_root(Path::new("")),
            Err(DiagnosticBag::single(
                DiagnosticProjectCommandFailure::Io {
                    operation: DiagnosticProjectOperation::WorkspacePath,
                    path: Path::new("").to_path_buf(),
                    error: DiagnosticIoErrorKind::from(error.kind()),
                }
                .diagnostic()
            ))
        );
    }

    #[test]
    fn a_relative_workspace_root_resolves_to_an_absolute_path_without_parent_components() {
        let current = std::env::current_dir().expect("the test process has a current directory");

        let root = workspace_root(Path::new("nested/../.")).expect("a relative directory resolves");

        assert_eq!(root, current);
    }
}
