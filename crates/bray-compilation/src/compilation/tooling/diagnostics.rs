use bray_diagnostics::DiagnosticBag;
use bray_source::SourceId;

use crate::compilation::diagnostics::SourceCheckPart;
use crate::compilation::state::Compilation;
use crate::fact::{CancellationToken, FactQueryError, QueryPriority};

impl Compilation {
    /// Returns source-load, syntax, and declaration diagnostics for one source.
    pub fn diagnostics_for_source(
        &self,
        source_id: SourceId,
        cancellation: &CancellationToken,
        priority: QueryPriority,
    ) -> Result<DiagnosticBag, FactQueryError> {
        self.run_semantic_query(cancellation, priority, || {
            // The scoped result owns diagnostics independently of the compilation cache.
            let source_diagnostics = self
                .source_diagnostics()
                .iter()
                .filter(|diagnostic| diagnostic.primary_span().is_some_and(|span| span.source_id() == source_id))
                .cloned()
                .collect::<DiagnosticBag>();

            let syntax = self.source_unit_syntax(source_id);
            let declarations = self.declaration_chunk(source_id);
            let mut bags = vec![&source_diagnostics];

            if let Some(syntax) = syntax {
                bags.push(syntax.diagnostics());
            }

            if let Some(declarations) = declarations {
                bags.push(declarations.diagnostics());
            }

            Ok(DiagnosticBag::merged_all(bags))
        })
    }

    /// Returns the semantic diagnostics of the declarations and bodies of one source.
    pub fn semantic_diagnostics_for_source(
        &self,
        source_id: SourceId,
        cancellation: &CancellationToken,
        priority: QueryPriority,
    ) -> Result<DiagnosticBag, FactQueryError> {
        self.run_semantic_query(cancellation, priority, || {
            if !self.admits_semantic_analysis() {
                return Ok(DiagnosticBag::new());
            }

            // The definitions of other sources can wait until something asks for them.
            let declarations = self.product_source_graph()?.declarations().source_declarations(source_id);

            self.evaluate_definitions_in_order(declarations, cancellation)?;

            let declarations = self.source_check(source_id, SourceCheckPart::Declarations, cancellation)?;
            let unneeded = self.source_check(source_id, SourceCheckPart::UnneededCode, cancellation)?;

            let found = declarations.iter().chain(unneeded.iter()).map(|(_, found)| found);

            self.explain_unresolved_names(DiagnosticBag::merged_all(found), cancellation)
        })
    }

    /// Returns diagnostics for a complete package check.
    pub fn diagnostics_for_package(
        &self,
        cancellation: &CancellationToken,
        priority: QueryPriority,
    ) -> Result<DiagnosticBag, FactQueryError> {
        self.run_semantic_query(cancellation, priority, || {
            // The returned bag remains owned after the package query cache is released.
            let diagnostics = self.check_diagnostics_with_cancellation(cancellation)?.clone();

            Ok(diagnostics)
        })
    }
}
