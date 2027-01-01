use bray_diagnostics::{
    Diagnostic, DiagnosticArg, DiagnosticKind, DiagnosticLabel, DiagnosticLabelKind, DiagnosticName, DiagnosticNote,
    DiagnosticNoteKind, DiagnosticRelatedLocation, DiagnosticRelatedLocationKind, SeverityKind,
};
use bray_source::SourceSpan;
use bray_symbols::{ImplementationSymbolId, TraitApplicationId, TypeId};

use super::path::declaration_path;
use super::ty::{diagnostic_applied_trait, diagnostic_type};
use crate::{CheckerQueryError, CheckerRequestContext};

/// Says that a type can't get a trait from its parts, because the part at `part` lacks it. `span` is the place that asks
/// for the trait.
pub fn part_lacks_trait_diagnostic<C: CheckerRequestContext + ?Sized>(
    context: &C,
    span: SourceSpan,
    part: SourceSpan,
    subject: TypeId,
    application: TraitApplicationId,
) -> Result<Diagnostic, CheckerQueryError<C::UpstreamError>> {
    Ok(Diagnostic::new(DiagnosticKind::CheckingPartLacksTrait, SeverityKind::Error)
        .with_primary_span(span)
        .with_label(DiagnosticLabel::primary(DiagnosticLabelKind::PartLacksTrait, span))
        .with_arg(DiagnosticArg::expected_type(diagnostic_applied_trait(context, application)?))
        .with_arg(DiagnosticArg::actual_type(diagnostic_type(context, subject)?))
        .with_related_location(DiagnosticRelatedLocation::new(
            DiagnosticRelatedLocationKind::PartWithoutTrait,
            part,
        ))
        .with_note(DiagnosticNote::new(DiagnosticNoteKind::ImplementTraitForPart)))
}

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

/// Says that a value outlives the storage at `dependency` that it borrows. `call` is the call whose declaration lets it
/// keep the borrow, with the note about that declaration.
pub(crate) fn escaping_storage_dependency_diagnostic(
    primary: SourceSpan,
    dependency: SourceSpan,
    call: Option<(SourceSpan, DiagnosticNoteKind)>,
) -> Diagnostic {
    let diagnostic = Diagnostic::new(DiagnosticKind::CheckingEscapingStorageDependency, SeverityKind::Error)
        .with_primary_span(primary)
        .with_label(DiagnosticLabel::primary(
            DiagnosticLabelKind::EscapingStorageDependency,
            primary,
        ))
        .with_related_location(DiagnosticRelatedLocation::new(
            DiagnosticRelatedLocationKind::DependencyStorageOrigin,
            dependency,
        ));

    let Some((call, note)) = call else {
        return diagnostic.with_note(DiagnosticNote::new(DiagnosticNoteKind::EscapingStorageDependencyResolution));
    };

    diagnostic
        .with_related_location(DiagnosticRelatedLocation::new(
            DiagnosticRelatedLocationKind::CallKeepsBorrow,
            call,
        ))
        .with_note(DiagnosticNote::new(note))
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
