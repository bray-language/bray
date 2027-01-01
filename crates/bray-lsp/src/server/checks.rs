//! The checks that the server makes on its own, to report what is wrong in the files of the workspace.

use std::collections::BTreeMap;

use bray_compilation::CancellationToken;
use bray_messages::DiagnosticRenderer;
use bray_symbols::ProductIdentity;
use crossbeam_channel::{Receiver, Sender};

use super::event_loop::Event;
use crate::panic::contain;
use crate::query::{FileDiagnostics, QueryError, document_report, product_report};
use crate::workspace::{CompilationRevision, DocumentSnapshot, ProductSnapshot, Workspace};

/// One product to check.
pub(super) struct Check {
    product: ProductSnapshot,
    renderer: DiagnosticRenderer,
    cancellation: CancellationToken,
}

/// A step of the running check.
pub(super) enum CheckEvent {
    /// What an open document has wrong by itself.
    Document(DocumentSnapshot, Result<FileDiagnostics, QueryError>),
    /// Every open document and every other file with a diagnostic.
    Product(Result<Vec<FileDiagnostics>, QueryError>),
    Ended,
}

/// Decides which product is checked next.
///
/// One check runs at a time, because it can use all threads of the compiler.
#[derive(Default)]
pub(super) struct Checks {
    running: Option<RunningCheck>,
    /// The generation of each product that was checked last.
    checked: BTreeMap<ProductIdentity, u64>,
}

pub(super) struct RunningCheck {
    pub(super) revision: CompilationRevision,
    cancellation: CancellationToken,
    /// Whether the client was told about a panic in this check.
    pub(super) reported_panic: bool,
}

impl Checks {
    /// Starts the check of a product that has changed since its last one, unless a check runs.
    ///
    /// The product with the document `first` goes before the others, and this document before the rest of the product.
    pub(super) fn start_next(
        &mut self,
        workspace: &Workspace,
        first: Option<&str>,
        renderer: DiagnosticRenderer,
    ) -> Option<Check> {
        if self.running.is_some() {
            return None;
        }

        let first_product = first.and_then(|uri| workspace.document(uri));
        let first_product = first_product.as_ref().map(|document| &document.compilation_revision);

        let revision = workspace
            .revisions()
            .filter(|revision| self.checked.get(&revision.product) != Some(&revision.generation))
            .min_by_key(|revision| Some(revision) != first_product)?;

        let mut product = workspace.product(&revision.product)?;

        product.documents.sort_by_key(|document| Some(document.uri.as_str()) != first);

        let cancellation = CancellationToken::new();

        self.running = Some(RunningCheck {
            revision,
            // The event loop cancels the check that the other thread runs.
            cancellation: cancellation.clone(),
            reported_panic: false,
        });

        Some(Check { product, renderer, cancellation })
    }

    /// Stops the running check. It starts again later if its product does not change.
    pub(super) fn cancel(&self) {
        if let Some(running) = &self.running {
            running.cancellation.cancel();
        }
    }

    /// Returns the check that an event comes from.
    pub(super) const fn running(&mut self) -> &mut RunningCheck {
        self.running.as_mut().expect("only a running check sends events")
    }

    pub(super) fn finish(&mut self) {
        let ended = self.running.take().expect("only a running check ends");

        if !ended.is_cancelled() {
            self.checked.insert(ended.revision.product, ended.revision.generation);
        }
    }

    pub(super) const fn is_idle(&self) -> bool {
        self.running.is_none()
    }
}

impl RunningCheck {
    /// Returns whether a newer text replaces what the check is for.
    pub(super) fn is_cancelled(&self) -> bool {
        self.cancellation.is_cancelled()
    }
}

/// Runs checks one after another until the event loop ends.
///
/// Each part reports on its own, so a compiler panic in one document leaves the results of the others. `retired` takes
/// the checked snapshots, which can be the last owners of a compilation that takes long to free.
pub(super) fn run_checks(checks: &Receiver<Check>, events: &Sender<Event>, retired: &Sender<Box<dyn Send>>) {
    for Check { product, renderer, cancellation } in checks {
        for document in &product.documents {
            if cancellation.is_cancelled() {
                break;
            }

            let report = contained(|| document_report(document, renderer, &cancellation));

            // The event loop keeps the snapshot to answer completions.
            let _ = events.send(Event::Check(CheckEvent::Document(document.clone(), report)));
        }

        if !cancellation.is_cancelled() {
            let report = contained(|| product_report(&product, renderer, &cancellation));

            let _ = events.send(Event::Check(CheckEvent::Product(report)));
        }

        let _ = retired.send(Box::new(product));

        if events.send(Event::Check(CheckEvent::Ended)).is_err() {
            break;
        }
    }
}

fn contained<T>(report: impl FnOnce() -> Result<T, QueryError>) -> Result<T, QueryError> {
    contain(report).unwrap_or_else(|panic| Err(QueryError::Panicked(panic)))
}

#[cfg(test)]
mod tests {
    use bray_messages::DiagnosticRenderer;

    use super::{Check, Checks};
    use crate::test_support::{ProjectFixture, apply, edit_change, open_change};
    use crate::workspace::Workspace;

    #[test]
    fn the_document_that_changed_last_comes_first() {
        let (workspace, [first, second]) = workspace();

        for last_changed in [first, second] {
            let check = start(&mut Checks::default(), &workspace, &last_changed).expect("the product needs a check");

            assert_eq!(check.product.documents.len(), 2);
            assert_eq!(check.product.documents[0].uri, last_changed);
        }
    }

    #[test]
    fn a_product_is_checked_again_only_after_a_change() {
        let (mut workspace, [uri, _]) = workspace();

        let mut checks = Checks::default();

        assert!(start(&mut checks, &workspace, &uri).is_some());
        assert!(start(&mut checks, &workspace, &uri).is_none(), "one check runs at a time");

        checks.finish();

        assert!(start(&mut checks, &workspace, &uri).is_none(), "nothing changed");

        apply(&mut workspace, vec![edit_change(&uri, 2, "module app;\n")]);

        assert!(start(&mut checks, &workspace, &uri).is_some());
    }

    #[test]
    fn a_cancelled_check_starts_again() {
        let (workspace, [uri, _]) = workspace();

        let mut checks = Checks::default();
        let cancelled = start(&mut checks, &workspace, &uri).expect("the product needs a check");

        checks.cancel();

        assert!(cancelled.cancellation.is_cancelled());

        checks.finish();

        assert!(start(&mut checks, &workspace, &uri).is_some());
    }

    fn start(checks: &mut Checks, workspace: &Workspace, last_changed: &str) -> Option<Check> {
        checks.start_next(workspace, Some(last_changed), DiagnosticRenderer::english())
    }

    /// Returns a workspace with two open documents in one product, and their URIs.
    fn workspace() -> (Workspace, [String; 2]) {
        let fixture = ProjectFixture::new();
        let other = fixture.add_source("other.bray", "module app;\n");

        let (mut workspace, uri) = fixture.open_workspace(fixture.source_text);

        apply(&mut workspace, vec![open_change(&other, "module app;\n")]);

        (workspace, [uri, other])
    }
}
