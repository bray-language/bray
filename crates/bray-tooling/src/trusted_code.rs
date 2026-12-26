use std::collections::BTreeSet;
use std::path::Path;

use bray_declarations::{DiscoveredModulePart, discover_source_unit_declarations};
use bray_diagnostics::{
    Diagnostic, DiagnosticArg, DiagnosticBag, DiagnosticKind, DiagnosticName, DiagnosticNote, DiagnosticNoteKind,
    SeverityKind,
};
use bray_parser::parse_source_unit;
use bray_project::{ProjectGraph, ProjectPackage, ProjectProduct, WORKSPACE_MANIFEST_FILE_NAME};
use bray_source::SourceLoader;

use crate::source_inputs_from_file_arguments;

/// Reports each package whose workspace entry accepts trusted code although the package has no trusted module.
///
/// Such an entry would accept the trusted code that a later version of the package adds.
pub fn unneeded_trust_diagnostics(graph: &ProjectGraph, workspace_root: &Path) -> DiagnosticBag {
    let diagnostics = graph
        .packages()
        .iter()
        .filter(|package| package.accepts_trusted_code() && !has_trusted_module(package, workspace_root))
        .map(|package| {
            Diagnostic::new(DiagnosticKind::ProjectManifestUnneededTrust, SeverityKind::Error)
                .with_arg(DiagnosticArg::file_path(workspace_root.join(WORKSPACE_MANIFEST_FILE_NAME)))
                .with_arg(DiagnosticArg::actual_package_identity(DiagnosticName::of(package.identity())))
                .with_note(DiagnosticNote::new(DiagnosticNoteKind::RemoveTrustedFromPackageEntry))
        })
        .collect::<Vec<_>>();

    DiagnosticBag::from(diagnostics)
}

/// Returns whether a source of any product of `package` declares a trusted module.
///
/// A source that can't be loaded counts as one, because the compiler reports it with an error of its own.
fn has_trusted_module(package: &ProjectPackage, workspace_root: &Path) -> bool {
    let sources = package
        .products()
        .iter()
        .flat_map(ProjectProduct::sources)
        .collect::<BTreeSet<_>>();

    sources
        .into_iter()
        .any(|source| declares_trusted_module(&source.beneath(workspace_root)).unwrap_or(true))
}

/// Returns `None` when the source can't be loaded.
fn declares_trusted_module(path: &Path) -> Option<bool> {
    let input = source_inputs_from_file_arguments([path]).ok()?.pop()?;
    let source = SourceLoader::new().load_input(input).ok()?;

    // Most sources don't mention the word, so they need no parsing.
    if !source.text().contains("trusted") {
        return Some(false);
    }

    let parsed = parse_source_unit(&source);

    Some(
        discover_source_unit_declarations(parsed.source_unit())
            .chunk()
            .module_parts()
            .iter()
            .any(DiscoveredModulePart::is_trusted),
    )
}
