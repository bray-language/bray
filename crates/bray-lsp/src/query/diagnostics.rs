//! What the server reports about the files of a product.

use std::collections::BTreeMap;

use bray_compilation::{CancellationToken, QueryPriority};
use bray_diagnostics::DiagnosticBag;
use bray_messages::DiagnosticRenderer;
use bray_source::SourceOrigin;

use super::requests::{QueryError, source};
use super::semantic::{document_diagnostics, lsp_diagnostics};
use crate::model::Diagnostic;
use crate::workspace::{DocumentSnapshot, ProductSnapshot};

/// The diagnostics of one file.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct FileDiagnostics {
    pub(crate) uri: String,
    /// The version that the client gave the text, if the file is open.
    pub(crate) version: Option<u64>,
    pub(crate) items: Vec<Diagnostic>,
    /// How many of the last items only the check of the whole product finds.
    pub(crate) found_by_product: usize,
}

/// Returns what a document has wrong by itself.
pub(crate) fn document_report(
    document: &DocumentSnapshot,
    renderer: DiagnosticRenderer,
    cancellation: &CancellationToken,
) -> Result<FileDiagnostics, QueryError> {
    // The check of a file takes every free worker, and the requests that someone waits for go first.
    let found = document_diagnostics(&document.compilation, document.source_id, cancellation, QueryPriority::Normal)?;

    Ok(FileDiagnostics {
        uri: document.uri.clone(),
        version: Some(document.revision),
        items: lsp_diagnostics(source(document)?, document.compilation.sources(), &found, renderer),
        found_by_product: 0,
    })
}

/// Returns the diagnostics of every open document and of every other file that has any.
pub(crate) fn product_report(
    product: &ProductSnapshot,
    renderer: DiagnosticRenderer,
    cancellation: &CancellationToken,
) -> Result<Vec<FileDiagnostics>, QueryError> {
    let compilation = product.compilation.as_ref();
    let found = compilation.diagnostics_for_package(cancellation, QueryPriority::Background)?;

    // An open document is reported even without diagnostics.
    let mut sources = product
        .documents
        .iter()
        .map(|document| (document.source_id, DiagnosticBag::new()))
        .collect::<BTreeMap<_, _>>();

    for diagnostic in &found {
        if let Some(span) = diagnostic.primary_span() {
            // Each source has a bag of its own.
            sources.entry(span.source_id()).or_default().add(diagnostic.clone());
        }
    }

    sources
        .into_iter()
        .filter_map(|(id, found)| {
            let source = compilation.source(id)?;
            let uri = source.origin().document_uri().ok().flatten()?;

            Some((source, uri, found))
        })
        .map(|(source, uri, found)| {
            let own = document_diagnostics(compilation, source.source_id(), cancellation, QueryPriority::Background)?;
            let own_count = own.len();
            let items = lsp_diagnostics(source, compilation.sources(), &own.merged(&found), renderer);

            let found_by_product = items
                .iter()
                .filter(|item| usize::try_from(item.data.diagnostic_ordinal).is_ok_and(|ordinal| ordinal >= own_count))
                .count();

            let version = matches!(source.origin(), SourceOrigin::LspDocument { .. }).then(|| source.version().raw());

            Ok(FileDiagnostics { uri, version, items, found_by_product })
        })
        .collect()
}
