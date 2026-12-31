use std::path::{Path, PathBuf};

use bray_diagnostics::{
    Diagnostic, DiagnosticArg, DiagnosticBag, DiagnosticIoErrorKind, DiagnosticKind, DiagnosticNote,
    DiagnosticNoteKind, DiagnosticProjectCommandFailure, DiagnosticProjectOperation, DiagnosticProjectSelectionProblem,
    SeverityKind,
};
use bray_messages::command_help as help;
use bray_standard_library::{PackageSourceAuthority, StandardLibraryRoot, ToolchainKey};

/// Options that decide which standard library and runtime a tool uses.
///
/// Only the command line can accept unofficial ones. An environment variable or a project file could come with a
/// downloaded project.
#[derive(clap::Args, Clone, Copy, Debug)]
pub struct ToolchainArguments {
    #[arg(long, global = true, help = help::ACCEPT_UNOFFICIAL_TOOLCHAIN)]
    accept_unofficial_toolchain: bool,
    #[arg(long, global = true, hide = true)]
    standard_library_source: bool,
}

impl ToolchainArguments {
    /// Returns whether the command accepts a standard library and a runtime that are not official.
    pub const fn accepts_unofficial_toolchain(self) -> bool {
        self.accept_unofficial_toolchain
    }

    /// Returns the authority of the compiled source. Only an official library may use the name of the standard library,
    /// unless the command accepts an unofficial one.
    pub fn source_authority(self) -> Result<PackageSourceAuthority, DiagnosticBag> {
        if !self.standard_library_source {
            return Ok(PackageSourceAuthority::Ordinary);
        }

        self.check_replaced_standard_library()?;

        Ok(PackageSourceAuthority::StandardLibrary)
    }

    /// Fails unless this compiler lets another package replace the official standard library.
    pub fn check_replaced_standard_library(self) -> Result<(), DiagnosticBag> {
        check_replaced_standard_library(ToolchainKey::required(self.accept_unofficial_toolchain))
    }

    /// Resolves the standard library directory that a command argument selected.
    pub fn standard_library_root(self, root: &Path) -> Result<StandardLibraryRoot, DiagnosticBag> {
        let root = std::path::absolute(root).map_err(|error| {
            DiagnosticBag::single(
                DiagnosticProjectCommandFailure::Io {
                    operation: DiagnosticProjectOperation::ToolchainRoot,
                    path: root.to_path_buf(),
                    error: DiagnosticIoErrorKind::from(error.kind()),
                }
                .diagnostic(),
            )
        })?;

        StandardLibraryRoot::try_new(&root)
            .map(|root| root.with_required_key(ToolchainKey::required(self.accept_unofficial_toolchain)))
            .ok_or_else(|| invalid_standard_library_root(root))
    }
}

fn check_replaced_standard_library(required_key: Option<ToolchainKey>) -> Result<(), DiagnosticBag> {
    if required_key.is_none() {
        return Ok(());
    }

    Err(DiagnosticBag::single(
        Diagnostic::new(DiagnosticKind::UnofficialStandardLibraryNotAccepted, SeverityKind::Error)
            .with_note(DiagnosticNote::new(DiagnosticNoteKind::AcceptUnofficialToolchain)),
    ))
}

fn invalid_standard_library_root(path: PathBuf) -> DiagnosticBag {
    DiagnosticBag::single(
        Diagnostic::new(DiagnosticKind::ProjectCommandSelectionInvalid, SeverityKind::Error).with_arg(
            DiagnosticArg::project_selection_problem(DiagnosticProjectSelectionProblem::InvalidStandardLibraryRoot {
                path,
            }),
        ),
    )
}

#[cfg(test)]
mod tests {
    use bray_diagnostics::DiagnosticKind;
    use bray_standard_library::ToolchainSigningKey;

    use super::check_replaced_standard_library;

    #[test]
    fn only_a_compiler_that_requires_a_key_protects_the_name_of_the_standard_library() {
        let key = ToolchainSigningKey::from_hex(&"1".repeat(64)).expect("the test key must decode");

        assert_eq!(check_replaced_standard_library(None), Ok(()));

        let diagnostics =
            check_replaced_standard_library(Some(key.public_key())).expect_err("the package must be rejected");

        bray_testing::assert_goal_state_diagnostic_kind(
            &diagnostics,
            DiagnosticKind::UnofficialStandardLibraryNotAccepted,
        );
    }
}
