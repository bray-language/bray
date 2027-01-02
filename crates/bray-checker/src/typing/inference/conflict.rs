use std::collections::{BTreeMap, BTreeSet};

use bray_bound_tree::{
    BoundControlTransferKind, BoundExpression, BoundExpressionId, BoundOperator, BoundReferenceTarget,
    BoundStructuredExpressionKind, MemberTarget, SelectedOperation, SemanticSelection, SemanticSelectionEntry,
};
use bray_compiler_known::{NumericRepresentationKind, RepresentationRole};
use bray_diagnostics::{
    Diagnostic, DiagnosticArg, DiagnosticArgName, DiagnosticKind, DiagnosticLabel, DiagnosticLabelKind, DiagnosticName,
    DiagnosticNote, DiagnosticNoteKind, DiagnosticRelatedLocation, DiagnosticRelatedLocationKind, DiagnosticType,
    SeverityKind,
};
use bray_source::SourceSpan;
use bray_symbols::{AnyLocalSymbolId, AnySymbolId, TypeData, TypeId};

use crate::diagnostic::{block_span, borrow_note, expression_snippet, expression_span, is_single_term};
use crate::representation::{named_type_arguments, representation_type, type_representation};
use crate::{
    CheckerQueryError, CheckerRequestContext, CheckerUnitView, built_in_conversion_plan_for_context,
    callable_contract_conversion_is_valid, callable_contract_note, declaration_path,
};

use super::check::diagnostic_type;
use super::constraints::is_lambda;
use super::context::{SourcedType, TypeSite};
use super::literal::{contextual_numeric_kind, is_literal_operation};
use super::session::FinishedExpressionTypes;
use super::values::{given_values, same_type_operands};

/// A value whose type differs from the type of the place that it goes to.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) struct PlaceConflict {
    pub(super) value: SourcedType,
    pub(super) expected: TypeId,
}

/// Two values with different types where one type is needed.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) struct ValueConflict {
    pub(super) first: SourcedType,
    pub(super) second: SourcedType,
}

impl ValueConflict {
    pub(super) fn new(left: SourcedType, right: SourcedType) -> Self {
        Self { first: left.min(right), second: left.max(right) }
    }
}

/// The mismatches that a unit reports.
pub(super) struct TypeConflicts {
    pub(super) places: Vec<PlaceConflict>,
    pub(super) values: Vec<ValueConflict>,
}

/// Adds a mismatch for each lambda whose own contract doesn't allow the type that its context gave it.
pub(super) fn add_lambda_conflicts<C>(
    request: CheckerUnitView<'_, C>,
    finished: &mut FinishedExpressionTypes,
) -> Result<(), CheckerQueryError<C::UpstreamError>>
where
    C: CheckerRequestContext + ?Sized,
{
    for (expression, result) in &finished.results {
        // The check of a reference to a function compares the contract of the function.
        let Some(own) = finished
            .own_types
            .get(expression)
            .copied()
            .filter(|_| is_lambda(request, *expression))
        else {
            continue;
        };

        if !result.is_recovered()
            && result.ty() != own
            && !callable_contract_conversion_is_valid(request.context(), own, result.ty())?
        {
            finished.conflicts.places.push(PlaceConflict {
                value: SourcedType { site: (*expression).into(), ty: own },
                expected: result.ty(),
            });
        }
    }

    Ok(())
}

/// Reports each value that does not have the type that it needs, except where a value belongs to a `deferred`
/// expression. A conversion has the type that is written after `as`, also when its operand has an error.
pub(super) fn conflict_diagnostics<C>(
    request: CheckerUnitView<'_, C>,
    conflicts: TypeConflicts,
    deferred: &BTreeSet<BoundExpressionId>,
    selections: &[SemanticSelectionEntry],
) -> Result<Vec<Diagnostic>, CheckerQueryError<C::UpstreamError>>
where
    C: CheckerRequestContext + ?Sized,
{
    let is_deferred = |value: SourcedType| match value.site {
        TypeSite::Expression(expression) => {
            deferred.contains(&expression)
                && !matches!(request.view().expression(expression), Some(BoundExpression::Conversion(_)))
        }
        TypeSite::BlockEnd(_) => false,
    };

    let mut diagnostics = Vec::new();
    let mut reported_operations = BTreeSet::new();

    let operations = if conflicts.places.len() > 1 {
        literal_operations(request)
    } else {
        BTreeMap::new()
    };

    let places = conflicts
        .places
        .into_iter()
        .filter(|conflict| !is_deferred(conflict.value))
        .collect::<BTreeSet<_>>();

    let explained = explained_by_operands(request, &places, &operations);

    for conflict in places.difference(&explained) {
        // The numbers of one operation have one type, so they are one mismatch.
        if let TypeSite::Expression(value) = conflict.value.site
            && let Some(operation) = outermost_operation(&operations, value)
            && !reported_operations.insert((operation, conflict.expected))
        {
            continue;
        }

        let span = site_span(request, conflict.value.site);

        let mut diagnostic = Diagnostic::new(DiagnosticKind::CheckingIncompatibleExpressionType, SeverityKind::Error)
            .with_primary_span(span)
            .with_label(DiagnosticLabel::primary(DiagnosticLabelKind::IncompatibleExpressionType, span))
            .with_arg(DiagnosticArg::expected_type(diagnostic_type(request, conflict.expected)?))
            .with_arg(DiagnosticArg::actual_type(diagnostic_type(request, conflict.value.ty)?));

        if let Some(note) = callable_contract_note(request.context(), conflict.value.ty, conflict.expected)? {
            diagnostic = diagnostic.with_note(note);
        } else if is_text(request, conflict.expected) && request.context().is_template(conflict.value.ty)? {
            diagnostic = diagnostic.with_note(DiagnosticNote::new(DiagnosticNoteKind::MakeStringOfTemplate));
        } else if let TypeSite::Expression(value) = conflict.value.site
            && let Some(note) = borrow_note(request, value, conflict.value.ty, conflict.expected)?
        {
            diagnostic = diagnostic.with_note(note);
        } else if let TypeSite::Expression(value) = conflict.value.site
            && let Some(note) = number_note(request, conflict, other_operand(request, value))?
        {
            diagnostic = diagnostic.with_note(note);
        } else if lacks_present_trait_result(request, conflict, selections) {
            diagnostic = diagnostic.with_note(DiagnosticNote::new(DiagnosticNoteKind::RequirePresentTraitResult));
        } else if let TypeSite::Expression(value) = conflict.value.site
            && let Some(note) = outcome_note(request, value, conflict)
        {
            diagnostic = diagnostic.with_note(DiagnosticNote::new(note));
        }

        let implementations = request
            .context()
            .differing_implementations(conflict.value.ty, conflict.expected)?;

        if let Some([value, expected]) = implementations {
            let [value, expected] = [
                declaration_path(request.context(), value.into_any())?,
                declaration_path(request.context(), expected.into_any())?,
            ]
            .map(|path| DiagnosticName::qualified(&path));

            diagnostic = diagnostic.with_note(
                DiagnosticNote::new(DiagnosticNoteKind::UseSameImplementation)
                    .with_arg(DiagnosticArg::referenced_name(value))
                    .with_arg(DiagnosticArg::declaration_name(expected)),
            );
        }

        diagnostics.push(explain_block_end(diagnostic, [conflict.value]));
    }

    for conflict in conflicts.values {
        if is_deferred(conflict.first) || is_deferred(conflict.second) {
            continue;
        }

        let mut values = [conflict.first, conflict.second].map(|value| (site_span(request, value.site), value));

        values.sort_by_key(|(span, _)| span.at_start());

        let [(first_span, first), (span, different)] = values;

        let mut diagnostic = Diagnostic::new(DiagnosticKind::CheckingDifferentValueTypes, SeverityKind::Error)
            .with_primary_span(span)
            .with_label(DiagnosticLabel::primary(DiagnosticLabelKind::DifferentValueType, span))
            .with_related_location(DiagnosticRelatedLocation::new(
                DiagnosticRelatedLocationKind::FirstValue,
                first_span,
            ))
            .with_arg(DiagnosticArg::first_value_type(diagnostic_type(request, first.ty)?))
            .with_arg(DiagnosticArg::actual_type(diagnostic_type(request, different.ty)?));

        let other = match first.site {
            TypeSite::Expression(other) => Some(other),
            TypeSite::BlockEnd(_) => None,
        };

        if let Some(note) = number_note(request, &PlaceConflict { value: different, expected: first.ty }, other)? {
            diagnostic = diagnostic.with_note(note);
        }

        diagnostics.push(explain_block_end(diagnostic, [first, different]));
    }

    Ok(diagnostics)
}

/// Explains a value that only needs another form: the value of a nullable, a future or a `Result`, a `Result` for a plain
/// value, the text of a value, or a result type for a returned value.
fn outcome_note<C>(
    request: CheckerUnitView<'_, C>,
    value: BoundExpressionId,
    conflict: &PlaceConflict,
) -> Option<DiagnosticNoteKind>
where
    C: CheckerRequestContext + ?Sized,
{
    let PlaceConflict { value: SourcedType { ty: actual, .. }, expected } = *conflict;
    let representation = |ty| type_representation(request, ty);
    let arguments = |ty, role| (representation(ty) == Some(role)).then(|| named_type_arguments(request, ty));

    let values = request.semantic_values();

    if let TypeData::Nullable(present) = values.type_data(actual)
        && (*present == expected
            || matches!(values.type_data(*present), TypeData::Borrow { target, .. } if *target == expected))
    {
        return Some(DiagnosticNoteKind::UsePresentValue);
    }

    if arguments(actual, RepresentationRole::Future).is_some_and(|types| types.first() == Some(&expected)) {
        return Some(DiagnosticNoteKind::AwaitFuture);
    }

    if arguments(actual, RepresentationRole::Result).is_some_and(|types| types.first() == Some(&expected)) {
        return Some(DiagnosticNoteKind::HandleResult);
    }

    if arguments(expected, RepresentationRole::Result).is_some_and(|types| types.contains(&actual)) {
        return Some(DiagnosticNoteKind::GiveResult);
    }

    let expected = present_type(request, expected);

    if let Some(note) = literal_note(request, value, actual, expected) {
        return Some(note);
    }

    let is_number = |ty| representation(ty).is_some_and(|role| role.numeric_kind().is_some());
    let is_character = |ty| representation(ty) == Some(RepresentationRole::ScalarChar);

    if is_number(expected) && is_text(request, actual) {
        return Some(DiagnosticNoteKind::ParseNumber);
    }

    if is_number(expected) && is_character(actual) || is_character(expected) && is_number(actual) {
        return Some(DiagnosticNoteKind::ConvertCharacter);
    }

    if representation(expected) == Some(RepresentationRole::String)
        && representation(actual).is_some_and(RepresentationRole::is_formatted_scalar)
    {
        return Some(DiagnosticNoteKind::FormatValue);
    }

    if representation(expected) == Some(RepresentationRole::ScalarBool) && is_number(actual) {
        return Some(DiagnosticNoteKind::CompareNumber);
    }

    let is_returned = request.view().expression_parent(value).is_some_and(|parent| {
        matches!(
            request.view().expression(parent),
            Some(BoundExpression::ControlTransfer(transfer)) if transfer.kind() == BoundControlTransferKind::Return
        )
    });

    (is_returned && representation(expected) == Some(RepresentationRole::Unit))
        .then_some(DiagnosticNoteKind::DeclareResultType)
}

/// Returns the type of the value that a nullable type can hold, or any other type itself.
fn present_type<C>(request: CheckerUnitView<'_, C>, ty: TypeId) -> TypeId
where
    C: CheckerRequestContext + ?Sized,
{
    match request.semantic_values().type_data(ty) {
        TypeData::Nullable(present) => *present,
        _ => ty,
    }
}

/// Explains a literal that only needs another spelling to fit its place.
fn literal_note<C>(
    request: CheckerUnitView<'_, C>,
    value: BoundExpressionId,
    actual: TypeId,
    expected: TypeId,
) -> Option<DiagnosticNoteKind>
where
    C: CheckerRequestContext + ?Sized,
{
    let expected_role = type_representation(request, expected);

    if contextual_numeric_kind(request, value) == Some(NumericRepresentationKind::Integer)
        && expected_role.and_then(RepresentationRole::numeric_kind) == Some(NumericRepresentationKind::Real)
    {
        return Some(DiagnosticNoteKind::WriteDecimalPoint);
    }

    let Some(BoundExpression::Literal(_)) = request.view().expression(value) else {
        return None;
    };

    let is_character = |ty| type_representation(request, ty) == Some(RepresentationRole::ScalarChar);

    (is_character(expected) && is_text(request, actual) || is_text(request, expected) && is_character(actual))
        .then_some(DiagnosticNoteKind::ChooseQuotes)
}

/// Explains how a number gets the type that its place needs. When every value of its type fits, the hint shows the
/// conversion. When only the other way round fits, it shows the conversion of `other`, the value that decides the type.
fn number_note<C>(
    request: CheckerUnitView<'_, C>,
    conflict: &PlaceConflict,
    other: Option<BoundExpressionId>,
) -> Result<Option<DiagnosticNote>, CheckerQueryError<C::UpstreamError>>
where
    C: CheckerRequestContext + ?Sized,
{
    let TypeSite::Expression(value) = conflict.value.site else {
        return Ok(None);
    };

    let actual = conflict.value.ty;

    let expected = present_type(request, conflict.expected);

    let is_number = |ty| type_representation(request, ty).is_some_and(|role| role.numeric_kind().is_some());

    // A literal takes the type of its place, so its value doesn't fit.
    if !is_number(actual) || !is_number(expected) || contextual_numeric_kind(request, value).is_some() {
        return Ok(None);
    }

    let untyped = [Some((value, expected)), other.map(|other| (other, actual))]
        .into_iter()
        .flatten()
        .find_map(|(number, target)| Some((number, untyped_number(request, number)?, target)));

    if let Some((number, literal, target)) = untyped {
        let target = diagnostic_type(request, target)?;

        return Ok(Some(
            DiagnosticNote::new(DiagnosticNoteKind::TypeNumber)
                .with_arg(DiagnosticArg::spelling(
                    DiagnosticArgName::ReferencedName,
                    expression_snippet(request, number),
                ))
                .with_arg(DiagnosticArg::converted_number(expression_snippet(request, literal), target)),
        ));
    }

    let converts = |source, target| {
        built_in_conversion_plan_for_context(request.context(), source, target).map(|conversion| conversion.is_some())
    };

    let conversion = match other {
        _ if converts(actual, expected)? => Some((value, expected)),
        Some(other) if converts(expected, actual)? => Some((other, actual)),
        _ => None,
    };

    let Some((number, target)) = conversion.filter(|(number, _)| is_single_term(request, *number)) else {
        return Ok(Some(DiagnosticNote::new(DiagnosticNoteKind::ConvertNumberByRule)));
    };

    Ok(Some(DiagnosticNote::new(DiagnosticNoteKind::ConvertNumber).with_arg(
        DiagnosticArg::converted_number(expression_snippet(request, number), diagnostic_type(request, target)?),
    )))
}

/// Returns the literal that gives a local its type, where nothing else says what number the local is.
fn untyped_number<C>(request: CheckerUnitView<'_, C>, value: BoundExpressionId) -> Option<BoundExpressionId>
where
    C: CheckerRequestContext + ?Sized,
{
    let Some(BoundExpression::Name(name)) = request.view().expression(value) else {
        return None;
    };

    let BoundReferenceTarget::Local(AnyLocalSymbolId::Binding(local)) = name.target() else {
        return None;
    };

    let source = request.unit().tree().type_source(local)?;

    let numbers = match request.view().expression(source)? {
        BoundExpression::Structured(range) if range.kind() == BoundStructuredExpressionKind::Range => range.operands(),
        _ => std::slice::from_ref(&source),
    };

    numbers
        .iter()
        .all(|number| contextual_numeric_kind(request, *number).is_some())
        .then(|| numbers.iter().copied().find(|number| is_single_term(request, *number)))
        .flatten()
}

/// Returns the left operand for the right operand of an operation on two values of one type, such as `left + right` or
/// `left < right`.
fn other_operand<C>(request: CheckerUnitView<'_, C>, value: BoundExpressionId) -> Option<BoundExpressionId>
where
    C: CheckerRequestContext + ?Sized,
{
    let operation = request.view().expression_parent(value)?;

    let Some(BoundExpression::Binary(binary)) = request.view().expression(operation) else {
        return None;
    };

    // The amount of a shift doesn't decide the type of the shifted number.
    let is_shift = matches!(binary.operator(), BoundOperator::ShiftLeft | BoundOperator::ShiftRight);

    match binary.operands() {
        [left, right] if *right == value && !is_shift => Some(*left),
        _ => None,
    }
}

/// Returns whether a type is `string` or a borrow of it.
fn is_text<C>(request: CheckerUnitView<'_, C>, ty: TypeId) -> bool
where
    C: CheckerRequestContext + ?Sized,
{
    let string = representation_type(request, RepresentationRole::String);

    ty == string
        || matches!(request.semantic_values().type_data(ty), TypeData::Borrow { target, .. } if *target == string)
}

/// Returns the mismatches that a mismatch of an operand explains. In `1 + number`, the operation has the type of
/// `number`, and the literal needs it. The numbers of an operation on literals are one mismatch, which is about the
/// operation.
fn explained_by_operands<C>(
    request: CheckerUnitView<'_, C>,
    places: &BTreeSet<PlaceConflict>,
    operations: &BTreeMap<BoundExpressionId, BoundExpressionId>,
) -> BTreeSet<PlaceConflict>
where
    C: CheckerRequestContext + ?Sized,
{
    let mut explained = BTreeSet::new();

    for conflict in places {
        let TypeSite::Expression(value) = conflict.value.site else {
            continue;
        };

        if is_literal_operation(request, value) {
            continue;
        }

        let (literals, others): (Vec<_>, Vec<_>) = same_type_operands(request, value)
            .iter()
            .flat_map(|operand| given_values(request.view(), *operand))
            .partition(|operand| contextual_numeric_kind(request, *operand).is_some());

        let has_mismatch = |operand: &BoundExpressionId| {
            places.contains(&PlaceConflict {
                value: SourcedType { site: (*operand).into(), ty: conflict.value.ty },
                expected: conflict.expected,
            })
        };

        if others.iter().any(has_mismatch) {
            let of_literals = places.iter().filter(|mismatch| {
                matches!(mismatch.value.site, TypeSite::Expression(number)
                    if literals.contains(&outermost_operation(operations, number).unwrap_or(number)))
            });

            explained.extend(of_literals.chain([conflict]).copied());
        } else if literals.iter().any(has_mismatch) {
            explained.insert(*conflict);
        }
    }

    explained
}

/// Returns the operation that each number of an operation on numeric literals belongs to, such as both numbers in
/// `1 + { yield 2; }`.
fn literal_operations<C>(request: CheckerUnitView<'_, C>) -> BTreeMap<BoundExpressionId, BoundExpressionId>
where
    C: CheckerRequestContext + ?Sized,
{
    let view = request.view();

    request
        .expressions()
        .filter(|(operation, _)| is_literal_operation(request, *operation))
        .flat_map(|(operation, expression)| {
            expression
                .child_expressions()
                .flat_map(move |operand| given_values(view, operand))
                .map(move |value| (value, operation))
        })
        .collect()
}

fn outermost_operation(
    operations: &BTreeMap<BoundExpressionId, BoundExpressionId>,
    value: BoundExpressionId,
) -> Option<BoundExpressionId> {
    std::iter::successors(operations.get(&value), |operation| operations.get(operation))
        .last()
        .copied()
}

/// Whether a value would fit if the trait member that gives it, called through the trait, always returned a value.
fn lacks_present_trait_result<C>(
    request: CheckerUnitView<'_, C>,
    conflict: &PlaceConflict,
    selections: &[SemanticSelectionEntry],
) -> bool
where
    C: CheckerRequestContext + ?Sized,
{
    let lacks_only_presence = matches!(
        request.semantic_values().type_data(conflict.value.ty),
        TypeData::Nullable(present) if *present == conflict.expected
    );

    let TypeSite::Expression(mut expression) = conflict.value.site else {
        return false;
    };

    if !lacks_only_presence {
        return false;
    }

    // An `await` gives what the call of an asynchronous member returns.
    while let Some(BoundExpression::Await(awaited)) = request.view().expression(expression) {
        expression = awaited.operand();
    }

    let Some(BoundExpression::Call(call)) = request.view().expression(expression) else {
        return false;
    };

    selections.iter().any(|entry| {
        entry.expression() == call.callee()
            && matches!(
                entry.selection(),
                SemanticSelection::Operation(SelectedOperation::Member(target))
                    if takes_body_from_trait(target)
            )
    })
}

/// Whether each implementation that a member can come from takes its body from the trait. The arguments select among
/// several implementations only later.
fn takes_body_from_trait(member: &MemberTarget) -> bool {
    match member.arms() {
        [] => matches!(member.member(), AnySymbolId::TraitCallableMember(_)),
        arms => arms.iter().all(|arm| takes_body_from_trait(&arm.member)),
    }
}

/// Reports each `none` where the type of its place has no `?`.
pub(super) fn add_absence_diagnostics<C>(
    request: CheckerUnitView<'_, C>,
    absences: &[(BoundExpressionId, TypeId)],
    deferred: &BTreeSet<BoundExpressionId>,
    diagnostics: &mut Vec<Diagnostic>,
) -> Result<(), CheckerQueryError<C::UpstreamError>>
where
    C: CheckerRequestContext + ?Sized,
{
    for &(expression, expected) in absences {
        if deferred.contains(&expression) {
            continue;
        }

        let span = expression_span(request, expression);
        let expected = diagnostic_type(request, expected)?;
        let nullable = nullable_place(expected.clone());

        diagnostics.push(
            Diagnostic::new(DiagnosticKind::CheckingAbsentValueWithoutNullableType, SeverityKind::Error)
                .with_primary_span(span)
                .with_label(DiagnosticLabel::primary(DiagnosticLabelKind::AbsentValue, span))
                .with_arg(DiagnosticArg::expected_type(expected))
                .with_note(
                    DiagnosticNote::new(DiagnosticNoteKind::NullableTypeRequired)
                        .with_arg(DiagnosticArg::expected_type(nullable)),
                ),
        );
    }

    Ok(())
}

/// Returns the nullable type to suggest for a place of type `ty`. A `?` at the end of `box T?` or `&T?` belongs to `T`,
/// although the whole type was meant.
fn nullable_place(ty: DiagnosticType) -> DiagnosticType {
    let ty = match ty {
        DiagnosticType::OwnedIndirection { storage, target } => DiagnosticType::OwnedIndirection {
            storage,
            target: Box::new(without_absence(*target)),
        },
        DiagnosticType::Borrow { kind, target } => {
            DiagnosticType::Borrow { kind, target: Box::new(without_absence(*target)) }
        }
        ty => ty,
    };

    DiagnosticType::Nullable(Box::new(ty))
}

fn without_absence(ty: DiagnosticType) -> DiagnosticType {
    match ty {
        DiagnosticType::Nullable(value) => *value,
        ty => ty,
    }
}

/// Says why the value is `unit` when no expression gives it.
fn explain_block_end(diagnostic: Diagnostic, values: impl IntoIterator<Item = SourcedType>) -> Diagnostic {
    let has_block_end = values.into_iter().any(|value| matches!(value.site, TypeSite::BlockEnd(_)));

    match has_block_end {
        true => diagnostic.with_note(DiagnosticNote::new(DiagnosticNoteKind::BlockEndGivesUnit)),
        false => diagnostic,
    }
}

fn site_span<C>(request: CheckerUnitView<'_, C>, site: TypeSite) -> SourceSpan
where
    C: CheckerRequestContext + ?Sized,
{
    match site {
        TypeSite::BlockEnd(block) => block_span(request, block),
        TypeSite::Expression(expression) => expression_span(request, expression),
    }
}
