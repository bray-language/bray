use bray_bound_tree::{
    AnyBoundNodeId, BoundExpression, BoundExpressionId, BoundStructuredExpression, BoundStructuredExpressionKind,
    BoundWalkEvent, CheckedExpressionTypes, SelectedPropagation, SelectedPropagationBoundary, SemanticSelection,
    SemanticSelectionEntry,
};
use bray_compiler_known::RepresentationRole;
use bray_diagnostics::{
    Diagnostic, DiagnosticArg, DiagnosticBag, DiagnosticKind, DiagnosticLabel, DiagnosticLabelKind, DiagnosticNote,
    DiagnosticNoteKind, DiagnosticPropagationProblem, DiagnosticType, SeverityKind,
};
use bray_symbols::{GenericArgument, TypeData, TypeId};

use crate::diagnostic::expression_span;
use crate::representation::type_representation;
use crate::{CheckerQueryError, CheckerRequestContext, CheckerUnitView};

use super::built_in_conversion_plan;

#[derive(Clone, Copy)]
struct ResultBoundary {
    target: SelectedPropagationBoundary,
    ty: TypeId,
}

pub(crate) fn select_propagations<C>(
    request: CheckerUnitView<'_, C>,
    types: &CheckedExpressionTypes,
) -> crate::CheckerQueryResult<Option<(Vec<SemanticSelectionEntry>, DiagnosticBag)>, C::UpstreamError>
where
    C: CheckerRequestContext + ?Sized,
{
    let expressions = || types.entries().map(|entry| entry.expression());

    // Only a propagation needs the regions around it, and most checks have none.
    if !expressions().any(|expression| propagation(request, expression).is_some()) {
        return Ok(Some((Vec::new(), DiagnosticBag::new())));
    }

    let block_owners = crate::unit::expression_block_owners(request, expressions());

    let mut boundaries = Vec::new();
    let mut entered_blocks = Vec::new();
    let mut entries = Vec::new();
    let mut diagnostics = DiagnosticBag::new();

    for event in request.view().walk(request.outermost_node()) {
        if request.is_cancelled() {
            return Ok(None);
        }

        match event {
            BoundWalkEvent::Enter(AnyBoundNodeId::Block(block)) => {
                let boundary = block_owners
                    .get(&block)
                    .and_then(|owner| types.expression(*owner))
                    .filter(|result| !result.is_recovered())
                    .and_then(|result| {
                        request.view().block(block).map(|block| ResultBoundary {
                            target: SelectedPropagationBoundary::YieldRegion(block.origin().source_anchor()),
                            ty: result.ty(),
                        })
                    });

                entered_blocks.push(boundary.is_some());

                if let Some(boundary) = boundary {
                    boundaries.push(boundary);
                }
            }
            BoundWalkEvent::Exit(AnyBoundNodeId::Block(_)) => {
                if entered_blocks.pop().unwrap_or(false) {
                    boundaries.pop();
                }
            }
            BoundWalkEvent::Enter(AnyBoundNodeId::Expression(expression)) => {
                let Some(selection) = select_propagation(request, types, expression, &boundaries)? else {
                    continue;
                };

                match selection {
                    Ok(selection) => entries.push(SemanticSelectionEntry::new(
                        expression,
                        SemanticSelection::Propagation(selection),
                    )),
                    Err(diagnostic) => diagnostics.add(diagnostic),
                }
            }
            BoundWalkEvent::Enter(AnyBoundNodeId::Pattern(_) | AnyBoundNodeId::CallableBody(_))
            | BoundWalkEvent::Exit(
                AnyBoundNodeId::Expression(_) | AnyBoundNodeId::Pattern(_) | AnyBoundNodeId::CallableBody(_),
            ) => {}
        }
    }

    Ok(Some((entries, diagnostics)))
}

/// Returns the expression if it is a propagation.
fn propagation<'view, C>(
    request: CheckerUnitView<'view, C>,
    expression: BoundExpressionId,
) -> Option<&'view BoundStructuredExpression>
where
    C: CheckerRequestContext + ?Sized,
{
    match request.view().expression(expression)? {
        BoundExpression::Structured(structured)
            if matches!(
                structured.kind(),
                BoundStructuredExpressionKind::NullablePropagation | BoundStructuredExpressionKind::ResultPropagation
            ) =>
        {
            Some(structured)
        }
        _ => None,
    }
}

/// Selects where a propagation goes, or the diagnostic for one whose operand or boundaries don't fit.
fn select_propagation<C>(
    request: CheckerUnitView<'_, C>,
    types: &CheckedExpressionTypes,
    expression: BoundExpressionId,
    boundaries: &[ResultBoundary],
) -> Result<Option<Result<SelectedPropagation, Diagnostic>>, CheckerQueryError<C::UpstreamError>>
where
    C: CheckerRequestContext + ?Sized,
{
    let Some(structured) = propagation(request, expression) else {
        return Ok(None);
    };

    let Some(operand) = structured.operands().first().copied() else {
        return Ok(None);
    };

    let Some(operand_type) = types.expression(operand) else {
        return Ok(None);
    };

    if operand_type.is_recovered() {
        return Ok(None);
    }

    let operand_diagnostic =
        |kind, other_form: Option<DiagnosticNoteKind>| -> Result<_, CheckerQueryError<C::UpstreamError>> {
            let span = expression_span(request, operand);

            let diagnostic = Diagnostic::new(kind, SeverityKind::Error)
                .with_primary_span(span)
                .with_label(DiagnosticLabel::primary(DiagnosticLabelKind::IncompatibleExpressionType, span))
                .with_arg(DiagnosticArg::actual_type(diagnostic_type(request, operand_type.ty())?));

            Ok(Some(Err(match other_form {
                Some(note) => diagnostic.with_note(DiagnosticNote::new(note)),
                None => diagnostic,
            })))
        };

    let representation = type_representation(request, operand_type.ty());
    let is_nullable = matches!(request.semantic_values().type_data(operand_type.ty()), TypeData::Nullable(_));

    if structured.kind() == BoundStructuredExpressionKind::NullablePropagation {
        if !is_nullable {
            let is_result = matches!(representation, Some(RepresentationRole::Result | RepresentationRole::RunResult));

            return operand_diagnostic(
                DiagnosticKind::CheckingPropagatedValueNotNullable,
                is_result.then_some(DiagnosticNoteKind::PropagateResult),
            );
        }

        return Ok(Some(match select_nullable_boundary(request, types, boundaries) {
            Some(boundary) => Ok(SelectedPropagation::Nullable {
                boundary: boundary.target,
                result_type: boundary.ty,
            }),
            None => Err(missing_boundary_diagnostic(
                request,
                expression,
                DiagnosticPropagationProblem::NullableBoundaryUnavailable {
                    operand: diagnostic_type(request, operand_type.ty())?,
                    available_boundaries: diagnostic_boundary_types(request, types, boundaries)?.into_boxed_slice(),
                },
            )),
        }));
    }

    match representation {
        Some(RepresentationRole::RunResult) => Ok(Some(Ok(SelectedPropagation::CurrentRun {
            success: crate::representation::union_payload(
                request,
                "RunResultVariant0Completed",
                "RunResultVariant0CompletedValue",
            ),
            panicked: crate::representation::union_payload(
                request,
                "RunResultVariant1Panicked",
                "RunResultVariant1PanickedReport",
            ),
            cancelled: crate::representation::union_variant(request, "RunResultVariant2Cancelled"),
        }))),
        Some(RepresentationRole::Result) => {
            let Some(error_type) = named_type_arguments(request, operand_type.ty()).get(1).copied() else {
                return Ok(None);
            };

            let success = crate::representation::union_payload(request, "ResultVariant0Ok", "ResultVariant0OkValue");

            if type_representation(request, error_type) == Some(RepresentationRole::Never) {
                return Ok(Some(Ok(SelectedPropagation::Infallible { success })));
            }

            Ok(Some(match select_result_boundary(request, types, boundaries, error_type)? {
                Ok((boundary, conversion)) => Ok(SelectedPropagation::Result {
                    boundary: boundary.target,
                    result_type: boundary.ty,
                    error_conversion: conversion,
                    error: crate::representation::union_payload(
                        request,
                        "ResultVariant1Error",
                        "ResultVariant1ErrorError",
                    ),
                    success,
                }),
                Err(available_errors) => Err(missing_boundary_diagnostic(
                    request,
                    expression,
                    DiagnosticPropagationProblem::ResultBoundaryUnavailable {
                        source_error: diagnostic_type(request, error_type)?,
                        available_errors: diagnostic_types(request, available_errors)?.into_boxed_slice(),
                    },
                )),
            }))
        }
        _ => operand_diagnostic(
            DiagnosticKind::CheckingTriedValueNotResult,
            is_nullable.then_some(DiagnosticNoteKind::PropagateNullableValue),
        ),
    }
}

fn select_nullable_boundary<C>(
    request: CheckerUnitView<'_, C>,
    types: &CheckedExpressionTypes,
    boundaries: &[ResultBoundary],
) -> Option<ResultBoundary>
where
    C: CheckerRequestContext + ?Sized,
{
    for boundary in boundaries.iter().rev().copied() {
        if is_nullable(request, boundary.ty) {
            return Some(boundary);
        }
    }

    let ty = types.callable_result_type()?;

    is_nullable(request, ty).then_some(ResultBoundary { target: SelectedPropagationBoundary::Callable, ty })
}

type ResultBoundarySelection = Result<(ResultBoundary, bray_bound_tree::SelectedConversion), Vec<TypeId>>;

fn select_result_boundary<C>(
    request: CheckerUnitView<'_, C>,
    types: &CheckedExpressionTypes,
    boundaries: &[ResultBoundary],
    error_type: TypeId,
) -> crate::CheckerQueryResult<ResultBoundarySelection, C::UpstreamError>
where
    C: CheckerRequestContext + ?Sized,
{
    let mut available_errors = Vec::new();

    for boundary in boundaries.iter().rev().copied().chain(
        types
            .callable_result_type()
            .map(|ty| ResultBoundary { target: SelectedPropagationBoundary::Callable, ty }),
    ) {
        if type_representation(request, boundary.ty) != Some(RepresentationRole::Result) {
            continue;
        }

        let Some(target_error) = named_type_arguments(request, boundary.ty).get(1).copied() else {
            continue;
        };

        if !available_errors.contains(&target_error) {
            available_errors.push(target_error);
        }

        if let Some(conversion) = built_in_conversion_plan(request, error_type, target_error)? {
            return Ok(Ok((boundary, conversion)));
        }
    }

    Ok(Err(available_errors))
}

fn diagnostic_boundary_types<C>(
    request: CheckerUnitView<'_, C>,
    types: &CheckedExpressionTypes,
    boundaries: &[ResultBoundary],
) -> Result<Vec<DiagnosticType>, CheckerQueryError<C::UpstreamError>>
where
    C: CheckerRequestContext + ?Sized,
{
    diagnostic_types(
        request,
        boundaries
            .iter()
            .rev()
            .map(|boundary| boundary.ty)
            .chain(types.callable_result_type()),
    )
}

fn diagnostic_types<C>(
    request: CheckerUnitView<'_, C>,
    types: impl IntoIterator<Item = TypeId>,
) -> Result<Vec<DiagnosticType>, CheckerQueryError<C::UpstreamError>>
where
    C: CheckerRequestContext + ?Sized,
{
    let mut diagnostics = Vec::new();

    for ty in types {
        let ty = diagnostic_type(request, ty)?;

        if !diagnostics.contains(&ty) {
            diagnostics.push(ty);
        }
    }

    Ok(diagnostics)
}

fn diagnostic_type<C>(
    request: CheckerUnitView<'_, C>,
    ty: TypeId,
) -> Result<DiagnosticType, CheckerQueryError<C::UpstreamError>>
where
    C: CheckerRequestContext + ?Sized,
{
    crate::diagnostic::diagnostic_type(request.context(), ty)
}

fn named_type_arguments<C>(request: CheckerUnitView<'_, C>, ty: TypeId) -> Vec<TypeId>
where
    C: CheckerRequestContext + ?Sized,
{
    let data = request.semantic_values().type_data(ty);

    let TypeData::Named { substitution, .. } = data else {
        return Vec::new();
    };

    let substitution = request.semantic_values().generic_substitution_data(*substitution);

    substitution
        .bindings()
        .iter()
        .filter_map(|binding| match binding.argument() {
            GenericArgument::Type(ty) => Some(ty),
            GenericArgument::Constant(_) => None,
        })
        .collect()
}

fn is_nullable<C>(request: CheckerUnitView<'_, C>, ty: TypeId) -> bool
where
    C: CheckerRequestContext + ?Sized,
{
    let data = request.semantic_values().type_data(ty);

    matches!(data, TypeData::Nullable(_))
}

fn missing_boundary_diagnostic<C>(
    request: CheckerUnitView<'_, C>,
    expression: BoundExpressionId,
    problem: DiagnosticPropagationProblem,
) -> Diagnostic
where
    C: CheckerRequestContext + ?Sized,
{
    let span = expression_span(request, expression);

    Diagnostic::new(DiagnosticKind::CheckingNoCompatiblePropagationBoundary, SeverityKind::Error)
        .with_primary_span(span)
        .with_label(DiagnosticLabel::primary(
            DiagnosticLabelKind::IncompatiblePropagationBoundary,
            span,
        ))
        .with_arg(DiagnosticArg::propagation_problem(problem))
        .with_note(DiagnosticNote::new(DiagnosticNoteKind::PropagationBoundaryMustMatch))
}
