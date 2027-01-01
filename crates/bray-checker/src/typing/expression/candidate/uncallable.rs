//! Errors for calls of what no call can use.

use std::collections::BTreeMap;

use bray_bound_tree::{
    BoundCallExpression, BoundExpression, BoundExpressionId, BoundReferenceTarget, CheckedExpressionTypes, MemberTarget,
};
use bray_diagnostics::{
    Diagnostic, DiagnosticArg, DiagnosticKind, DiagnosticLabel, DiagnosticLabelKind, DiagnosticNote,
    DiagnosticNoteKind, SeverityKind,
};
use bray_symbols::{NamedTypeSymbolId, TypeData, TypeId};

use super::prepare::PreparedCall;
use super::receiver::is_qualifier;
use crate::diagnostic::{diagnostic_type, expression_span};
use crate::{CheckerQueryResult, CheckerRequestContext, CheckerUnitView};

/// Returns the error for a call that nothing could be a candidate for: its callee is a value that isn't callable, or a
/// type without an unnamed constructor. Returns nothing when the callee is something else or has no type.
pub(super) fn uncallable_diagnostic<C>(
    request: CheckerUnitView<'_, C>,
    types: &CheckedExpressionTypes,
    prepared: &PreparedCall,
    member_targets: &BTreeMap<BoundExpressionId, MemberTarget>,
) -> CheckerQueryResult<Option<Diagnostic>, C::UpstreamError>
where
    C: CheckerRequestContext + ?Sized,
{
    let Some(BoundExpression::Call(call)) = request.view().expression(prepared.expression) else {
        return Ok(None);
    };

    let callee = call.callee();

    let ty = types
        .expression(callee)
        .filter(|callee| !callee.is_recovered())
        .map(|callee| callee.ty())
        .filter(|ty| !matches!(request.semantic_values().type_data(*ty), TypeData::Callable(_)));

    let (diagnostic, note) = if is_qualifier(request, member_targets, callee) {
        let Some(definition) = named_type(request, callee, ty) else {
            return Ok(None);
        };

        (
            Diagnostic::new(DiagnosticKind::CheckingNoUnnamedConstructor, SeverityKind::Error),
            construction_note(request, definition),
        )
    } else if let Some(ty) = ty {
        (
            Diagnostic::new(DiagnosticKind::CheckingUncallableValue, SeverityKind::Error)
                .with_arg(DiagnosticArg::actual_type(diagnostic_type(request.context(), ty)?)),
            callable_note(request, call, ty),
        )
    } else {
        return Ok(None);
    };

    let span = expression_span(request, callee);

    let diagnostic = diagnostic
        .with_primary_span(span)
        .with_label(DiagnosticLabel::primary(DiagnosticLabelKind::UncallableCallee, span));

    Ok(Some(match note {
        Some(note) => diagnostic.with_note(DiagnosticNote::new(note)),
        None => diagnostic,
    }))
}

/// Returns the declared type that a callee names.
fn named_type<C>(
    request: CheckerUnitView<'_, C>,
    callee: BoundExpressionId,
    ty: Option<TypeId>,
) -> Option<NamedTypeSymbolId>
where
    C: CheckerRequestContext + ?Sized,
{
    if let Some(BoundExpression::Name(name)) = request.view().expression(callee)
        && let BoundReferenceTarget::Surface(symbol) = name.target().declared()
    {
        return NamedTypeSymbolId::try_from_any(symbol);
    }

    match request.semantic_values().type_data(ty?) {
        TypeData::Named { definition, .. } => Some(*definition),
        _ => None,
    }
}

/// Returns how to make a value of a type that has no unnamed constructor.
fn construction_note<C>(request: CheckerUnitView<'_, C>, definition: NamedTypeSymbolId) -> Option<DiagnosticNoteKind>
where
    C: CheckerRequestContext + ?Sized,
{
    let NamedTypeSymbolId::Struct(structure) = definition else {
        return Some(DiagnosticNoteKind::ConstructVariant);
    };

    let symbols = request.context().available_compiler_known_symbols();

    match symbols.symbol_representation(structure) {
        Some(role) if role.numeric_kind().is_some() => Some(DiagnosticNoteKind::ConvertNumberByRule),
        Some(_) => None,
        None => Some(DiagnosticNoteKind::ConstructFromFields),
    }
}

/// Returns what to write instead of a call of a value of a type.
fn callable_note<C>(
    request: CheckerUnitView<'_, C>,
    call: &BoundCallExpression,
    ty: TypeId,
) -> Option<DiagnosticNoteKind>
where
    C: CheckerRequestContext + ?Sized,
{
    // A value has no generic arguments. The program meant two comparisons, as in `a < b || c > (d)`.
    if !call.generic_arguments().is_empty() {
        return Some(DiagnosticNoteKind::ParenthesizeComparison);
    }

    let is_member = matches!(request.view().expression(call.callee()), Some(BoundExpression::MemberAccess(_)));

    if is_member && call.arguments().is_empty() {
        return Some(DiagnosticNoteKind::ReadMemberWithoutCall);
    }

    let values = request.semantic_values();

    let (TypeData::Borrow { target, .. } | TypeData::OwnedIndirection { target, .. }) = values.type_data(ty) else {
        return None;
    };

    matches!(values.type_data(*target), TypeData::Callable(_)).then_some(DiagnosticNoteKind::DereferenceCallable)
}
