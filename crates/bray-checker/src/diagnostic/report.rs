use bray_diagnostics::{
    Diagnostic, DiagnosticArg, DiagnosticKind, DiagnosticLabel, DiagnosticLabelKind, DiagnosticName, DiagnosticNote,
    DiagnosticNoteKind, DiagnosticRelatedLocation, DiagnosticRelatedLocationKind, SeverityKind,
};
use bray_source::SourceSpan;
use bray_symbols::{ImplementationSymbolId, TypeId};

use super::path::declaration_path;
use super::ty::diagnostic_type;
use crate::{CheckerQueryError, CheckerRequestContext};

/// Says that an import would bring in the implementation that a type lacks at `span`.
pub fn unimported_implementation_diagnostic<C: CheckerRequestContext + ?Sized>(
    context: &C,
    span: SourceSpan,
    implementation: ImplementationSymbolId,
    subject: TypeId,
) -> Result<Diagnostic, CheckerQueryError<C::UpstreamError>> {
    let path = declaration_path(context, implementation.into_any())?;

    Ok(
        Diagnostic::new(DiagnosticKind::CheckingImplementationNotImported, SeverityKind::Error)
            .with_primary_span(span)
            .with_label(DiagnosticLabel::primary(DiagnosticLabelKind::SelectionFailure, span))
            .with_arg(DiagnosticArg::declaration_name(DiagnosticName::qualified(&path)))
            .with_arg(DiagnosticArg::actual_type(diagnostic_type(context, subject)?))
            .with_note(DiagnosticNote::new(DiagnosticNoteKind::ImportImplementation)),
    )
}

pub(crate) fn escaping_storage_dependency_diagnostic(primary: SourceSpan, dependency: SourceSpan) -> Diagnostic {
    Diagnostic::new(DiagnosticKind::CheckingEscapingStorageDependency, SeverityKind::Error)
        .with_primary_span(primary)
        .with_label(DiagnosticLabel::primary(
            DiagnosticLabelKind::EscapingStorageDependency,
            primary,
        ))
        .with_related_location(DiagnosticRelatedLocation::new(
            DiagnosticRelatedLocationKind::DependencyStorageOrigin,
            dependency,
        ))
        .with_note(DiagnosticNote::new(DiagnosticNoteKind::EscapingStorageDependencyResolution))
}

/// Attaches caller context to diagnostics that have no more specific source location.
pub fn anchor_diagnostics(
    diagnostics: &mut bray_diagnostics::DiagnosticBag,
    label: DiagnosticLabelKind,
    source: impl FnOnce() -> Option<SourceSpan>,
) {
    if !diagnostics.iter().any(|diagnostic| diagnostic.primary_span().is_none()) {
        return;
    }

    let Some(span) = source() else {
        return;
    };

    *diagnostics = diagnostics
        .iter()
        .map(|diagnostic| {
            if diagnostic.primary_span().is_some() {
                diagnostic.clone()
            } else {
                diagnostic
                    .clone()
                    .with_primary_span(span)
                    .with_label(bray_diagnostics::DiagnosticLabel::primary(label, span))
            }
        })
        .collect();
}

/// Reports that code uses a value of `ty`, whose parts contain ever larger versions of a type.
pub(crate) fn report_endless_type<C: crate::CheckerRequestContext + ?Sized>(
    request: crate::CheckerUnitView<'_, C>,
    ty: TypeId,
    diagnostics: &mut bray_diagnostics::DiagnosticBag,
) -> Result<(), CheckerQueryError<C::UpstreamError>> {
    let source = request.unit().key().source();
    let span = source.span();

    diagnostics.add(
        Diagnostic::new(DiagnosticKind::CheckingEndlessType, SeverityKind::Error)
            .with_primary_span(span)
            .with_label(DiagnosticLabel::primary(DiagnosticLabelKind::EndlessType, span))
            .with_arg(bray_diagnostics::DiagnosticArg::actual_type(diagnostic_type(
                request.context(),
                ty,
            )?))
            .with_note(DiagnosticNote::new(DiagnosticNoteKind::ContainSameOrSmallerTypes)),
    );

    Ok(())
}
