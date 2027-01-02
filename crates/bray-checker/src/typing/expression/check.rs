use std::collections::BTreeSet;

use bray_bound_tree::{
    BoundExpression, BoundExpressionId, BoundStructuredExpressionKind, CheckedExpressionSemantics,
    CheckedExpressionTypes, CheckedLiteralValues, CheckedPatterns, CheckedSemanticSelections,
    DeclaredValueTypeTemplates, ExpressionCandidateSet, MemberTarget, SelectedOperation, SemanticSelection,
    SemanticSelectionEntry,
};
use bray_compiler_known::RepresentationRole;
use bray_diagnostics::{DiagnosticBag, DiagnosticResult};
use bray_symbols::{
    CallableSignatureQuery, GenericConstraintsQuery, GenericTypeConstraintsQuery, StructFieldTypeQuery, TypeId,
    UnionPayloadFieldTypeQuery,
};

use super::built_in_operator;
use super::candidate::{PreparedExpressions, SelectedExpressions, converge, final_selections, prepare_calls};
use super::declared::{PreparedDeclaredTypes, defer_return_operands, prepare_declared_types};
use super::order::{KnownTypes, TypeSource};
use super::pattern_reference::{
    PreparedPatternReferences, expression_uses_pattern_binding, pattern_binding_reference,
    prepare_pattern_binding_references,
};
use crate::asynchronous::check_asynchronous_operations;
use crate::typing::expression::check_literal_values;
use crate::typing::inference::{ExpressionTypeSession, SessionProgress, finish_expression_types_with_deferred};
use crate::typing::parts::check_parts_loops;
use crate::typing::pattern::check_source_patterns;
use crate::typing::selection::select_propagations;
use crate::unit::assert_unit_inputs;
use crate::{
    CheckerOutcome, CheckerQueryError, CheckerQueryResult, CheckerRequestContext, CheckerSemanticQueryProvider,
    CheckerUnitView, ExpressionTypeInput, NestedCallableEvidence, PatternCheckInput, PatternSubjectType,
};

/// What every check of a unit or of a part of it needs.
pub struct ExpressionCheckInput {
    declared: PreparedDeclaredTypes,
    declared_patterns: PatternCheckInput,
    expressions: PreparedExpressions,
}

impl ExpressionCheckInput {
    /// Prepares the checks of one unit.
    pub(crate) fn prepare<C>(
        request: CheckerUnitView<'_, C>,
        declared_types: &DeclaredValueTypeTemplates,
        nested_callables: &[NestedCallableEvidence],
        function_types: &[(BoundExpressionId, TypeId)],
        candidate_sets: &[ExpressionCandidateSet],
    ) -> CheckerQueryResult<Self, C::UpstreamError>
    where
        C: CheckerRequestContext
            + CheckerSemanticQueryProvider<GenericConstraintsQuery>
            + CheckerSemanticQueryProvider<GenericTypeConstraintsQuery>
            + ?Sized,
    {
        assert_unit_inputs(
            request,
            [("declared value types", (declared_types.unit(), declared_types.kind()))],
        );

        let declared = prepare_declared_types(request, declared_types, nested_callables, function_types)?
            .into_value()
            .ok_or(CheckerQueryError::Cancelled)?;

        let expressions = prepare_calls(request, nested_callables, candidate_sets)?
            .into_value()
            .ok_or(CheckerQueryError::Cancelled)?;

        Ok(Self {
            declared,
            declared_patterns: PatternCheckInput::new().with_declared_pattern_types(declared_types),
            expressions,
        })
    }

    pub(super) const fn callable_result_type(&self) -> Option<TypeId> {
        self.declared.input.callable_result_type()
    }

    /// Checks what depends on the types of the whole unit. A `?` or a `try` leaves the innermost block whose type fits,
    /// so this selects where each of them goes. It also reports the errors of the declared types and the calls.
    pub(crate) fn finish_unit<C>(
        &self,
        request: CheckerUnitView<'_, C>,
        semantics: CheckedExpressionSemantics,
    ) -> CheckerQueryResult<DiagnosticResult<CheckedExpressionSemantics>, C::UpstreamError>
    where
        C: CheckerRequestContext + ?Sized,
    {
        let is_selected = |operation| semantics.selections().expression(operation).is_some();

        let (propagations, propagation_diagnostics) =
            select_propagations(request, semantics.types(), is_selected)?.ok_or(CheckerQueryError::Cancelled)?;

        let semantics = semantics.with_selections(propagations);

        let diagnostics = DiagnosticBag::merged_all([
            &propagation_diagnostics,
            &self.declared.diagnostics,
            self.expressions.diagnostics(),
            &check_asynchronous_operations(request, semantics.selections()),
            &check_parts_loops(request, semantics.types()).unwrap_or_default(),
        ]);

        Ok(DiagnosticResult::new(semantics, diagnostics))
    }

    /// Returns the type that an expression has without another check, from its declaration, from the variable that it
    /// names or because it is a receiver whose type is known. There is none when one of them has an error or when they
    /// disagree.
    pub fn type_before_check<C>(
        &self,
        request: CheckerUnitView<'_, C>,
        known: &KnownTypes,
        expression: BoundExpressionId,
    ) -> Option<TypeId>
    where
        C: CheckerRequestContext + ?Sized,
    {
        if let Some(ty) = known.receiver(expression) {
            return Some(ty);
        }

        let mut declared = self.declared.input.evidence_of(expression);

        let ty = match pattern_binding_reference(request, expression) {
            Some(variable) => known.variable(variable).filter(|variable| !variable.is_recovered())?.ty(),
            None => declared.next()?,
        };

        (declared.all(|declared| declared == ty) && !request.semantic_values().type_has_error(ty)).then_some(ty)
    }

    /// Checks the patterns that get their values from one source. `selected` holds what the operations of the source
    /// make of its value.
    pub(crate) fn check_variables<C>(
        &self,
        request: CheckerUnitView<'_, C>,
        types: &CheckedExpressionTypes,
        source: &TypeSource,
        selected: Vec<PatternSubjectType>,
    ) -> CheckerQueryResult<CheckedPatterns, C::UpstreamError>
    where
        C: CheckerRequestContext
            + CheckerSemanticQueryProvider<StructFieldTypeQuery>
            + CheckerSemanticQueryProvider<UnionPayloadFieldTypeQuery>
            + ?Sized,
    {
        let input = self
            .declared_patterns
            .declared_types_of(source.patterns().iter().map(|source| source.pattern()))
            .with_subject_types(selected);

        check_source_patterns(request, types, &input, source.patterns())
    }
}

/// Checks the types and the operations of a unit, or of the part of it that `request` is limited to.
pub(crate) fn check_expression_semantics<C>(
    request: CheckerUnitView<'_, C>,
    input: &ExpressionCheckInput,
    operation_input: &ExpressionTypeInput,
) -> CheckerOutcome<(CheckedExpressionTypes, CheckedSemanticSelections, CheckedLiteralValues), C::UpstreamError>
where
    C: CheckerRequestContext
        + CheckerSemanticQueryProvider<CallableSignatureQuery>
        + CheckerSemanticQueryProvider<GenericConstraintsQuery>
        + CheckerSemanticQueryProvider<GenericTypeConstraintsQuery>
        + ?Sized,
{
    let Some(mut session) = ExpressionTypeSession::begin(request, operation_input.operation_selections()).into_value()
    else {
        return CheckerOutcome::Cancelled;
    };

    let references = prepare_pattern_binding_references(request, session.expressions());

    let prepared = match infer_types(request, input, &references, operation_input, &mut session) {
        Ok(SessionProgress::Complete(prepared)) => prepared,
        Ok(SessionProgress::Cancelled) => return CheckerOutcome::Cancelled,
        Err(error) => return CheckerOutcome::from_query_error(error),
    };

    finish_expression_check(request, input, session, prepared, references, operation_input)
}

fn infer_types<'input, C>(
    request: CheckerUnitView<'_, C>,
    input: &'input ExpressionCheckInput,
    references: &PreparedPatternReferences,
    operation_input: &ExpressionTypeInput,
    session: &mut ExpressionTypeSession<'_, C>,
) -> CheckerQueryResult<SessionProgress<SelectedExpressions<'input>>, C::UpstreamError>
where
    C: CheckerRequestContext
        + CheckerSemanticQueryProvider<CallableSignatureQuery>
        + CheckerSemanticQueryProvider<GenericConstraintsQuery>
        + CheckerSemanticQueryProvider<GenericTypeConstraintsQuery>
        + ?Sized,
{
    let mut prepared = input.expressions.select(request, session.expressions());

    prepared.add_operation_selections(operation_input.operation_selections());

    prepared.defer(
        session
            .expressions()
            .iter()
            .copied()
            .filter(|expression| input.declared.deferred.contains(expression)),
    );

    prepared.defer(references.deferred.iter().copied());

    // Resolved value operations have complete type evidence. A target such as `value.*` and a tuple element have only
    // that and no selection. Keep generic method callees deferred while their call instantiates the member's open
    // signature.
    let resolved = operation_input
        .operation_selections()
        .iter()
        .map(SemanticSelectionEntry::expression)
        .chain(operation_input.evidence().iter().map(|evidence| evidence.expression()));

    for expression in resolved {
        if !request.view().is_callee(expression) {
            prepared.deferred_mut().remove(&expression);
        }
    }

    if input.declared.unsupported_callable_result {
        defer_return_operands(request, session.expressions(), prepared.deferred_mut());
    }

    let declared = input.declared.input.declared_types_of(session.expressions());

    let replaced_evidence = declared
        .evidence()
        .iter()
        .filter_map(|evidence| {
            expression_uses_pattern_binding(request, evidence.expression()).then_some(evidence.expression())
        })
        .collect::<BTreeSet<_>>();

    session.apply_input_replacing_evidence(&declared, &replaced_evidence);
    session.apply_input(operation_input);

    for evidence in &references.evidence {
        session.add_evidence(evidence.expression(), evidence.ty());
    }

    built_in_operator::apply_evidence(request, prepared.built_in_operators(), session);

    if converge(request, &prepared, session)?.is_cancelled() {
        return Ok(SessionProgress::Cancelled);
    }

    let mut converged = session.revision();

    apply_await_completion_evidence(request, session);

    loop {
        session.apply_next_defaults();

        if session.revision() == converged {
            break;
        }

        if converge(request, &prepared, session)?.is_cancelled() {
            return Ok(SessionProgress::Cancelled);
        }

        converged = session.revision();
    }

    Ok(SessionProgress::Complete(prepared))
}

fn apply_await_completion_evidence<C>(request: CheckerUnitView<'_, C>, session: &mut ExpressionTypeSession<'_, C>)
where
    C: CheckerRequestContext + ?Sized,
{
    let awaits = session
        .expressions()
        .iter()
        .filter_map(|expression| match request.view().expression(*expression) {
            Some(BoundExpression::Await(awaited)) => Some((*expression, awaited.operand())),
            _ => None,
        })
        .collect::<Vec<_>>();

    for (expression, operand) in awaits {
        let Some(future) = session.expression_type(operand) else {
            continue;
        };

        let Some(completion) = request.available_compiler_known_symbols().unary_representation_argument(
            request.semantic_values(),
            RepresentationRole::Future,
            future.ty(),
        ) else {
            continue;
        };

        session.add_evidence(expression, completion);
    }
}

/// Whether the types that a construction, a borrow or a conversion was selected for are still the types of its expressions.
fn fits_types<C>(
    request: CheckerUnitView<'_, C>,
    types: &CheckedExpressionTypes,
    entry: &SemanticSelectionEntry,
) -> bool
where
    C: CheckerRequestContext + ?Sized,
{
    match (request.view().expression(entry.expression()), entry.selection()) {
        (
            Some(
                BoundExpression::BoxConstruction(_)
                | BoundExpression::StructConstruction(_)
                | BoundExpression::LeadingDotVariant(_)
                | BoundExpression::UnqualifiedVariant(_),
            ),
            selection,
        )
        | (Some(BoundExpression::PatternReference(_)), selection @ SemanticSelection::Operation(_)) => {
            selection.result_type() == types.expression(entry.expression()).map(|ty| ty.ty())
        }
        (Some(BoundExpression::Structured(structured)), selection)
            if structured.kind() == BoundStructuredExpressionKind::Borrow =>
        {
            selection.result_type() == types.expression(entry.expression()).map(|ty| ty.ty())
        }
        (
            Some(BoundExpression::Conversion(source)),
            SemanticSelection::Operation(SelectedOperation::Conversion(conversion)),
        ) => types
            .expression(source.operand())
            .is_some_and(|operand| operand.is_recovered() || operand.ty() == conversion.source_type()),
        _ => true,
    }
}

/// Returns the selections of the members that several implementations provide. The call of each one selected its
/// implementation. Without one, the member has no selection.
fn provided_members<C>(
    request: CheckerUnitView<'_, C>,
    operations: &[SemanticSelectionEntry],
    calls: &[SemanticSelectionEntry],
) -> Vec<SemanticSelectionEntry>
where
    C: CheckerRequestContext + ?Sized,
{
    operations
        .iter()
        .filter_map(|entry| {
            let member = member_with_arms(entry)?;
            let call = request.view().expression_parent(entry.expression())?;

            let selected = calls.iter().find_map(|entry| match entry.selection() {
                SemanticSelection::Call(selected) if entry.expression() == call => Some(selected),
                _ => None,
            })?;

            // The entry shares the contents of the member.
            let member = member.provided_by(selected.implementation())?.clone();

            Some(SemanticSelectionEntry::new(
                entry.expression(),
                SemanticSelection::Operation(SelectedOperation::Member(member)),
            ))
        })
        .collect()
}

/// Returns the member that an operation selects when several implementations provide it.
fn member_with_arms(entry: &SemanticSelectionEntry) -> Option<&MemberTarget> {
    match entry.selection() {
        SemanticSelection::Operation(SelectedOperation::Member(target)) if !target.arms().is_empty() => Some(target),
        _ => None,
    }
}

fn finish_expression_check<C>(
    request: CheckerUnitView<'_, C>,
    input: &ExpressionCheckInput,
    session: ExpressionTypeSession<'_, C>,
    prepared: SelectedExpressions<'_>,
    references: PreparedPatternReferences,
    operation_input: &ExpressionTypeInput,
) -> CheckerOutcome<(CheckedExpressionTypes, CheckedSemanticSelections, CheckedLiteralValues), C::UpstreamError>
where
    C: CheckerRequestContext
        + CheckerSemanticQueryProvider<CallableSignatureQuery>
        + CheckerSemanticQueryProvider<GenericConstraintsQuery>
        + CheckerSemanticQueryProvider<GenericTypeConstraintsQuery>
        + ?Sized,
{
    let iteration_sources = operation_input.iteration_sources();
    let operation_selections = operation_input.operation_selections();

    let type_result = match finish_expression_types_with_deferred(
        request,
        session,
        prepared.deferred(),
        &references.deferred,
        &input.declared.byte_arrays,
        operation_selections,
    ) {
        CheckerOutcome::Complete(result) => result,
        CheckerOutcome::Cancelled => return CheckerOutcome::Cancelled,
        CheckerOutcome::UpstreamFailure(error) => {
            return CheckerOutcome::UpstreamFailure(error);
        }
    };

    let (types, mut type_diagnostics) = type_result.into_parts();

    let selected = final_selections(request, &types, &mut type_diagnostics, &references, &prepared, operation_input);

    let (mut entries, selection_diagnostics) = match selected {
        Ok(Some(result)) => result,
        Ok(None) => return CheckerOutcome::Cancelled,
        Err(error) => return CheckerOutcome::from_query_error(error),
    };

    entries.extend(references.selections);

    let operations = operation_selections
        .iter()
        .map(SemanticSelectionEntry::expression)
        .collect::<BTreeSet<_>>();

    entries.retain(|entry| !operations.contains(&entry.expression()));

    entries.extend(provided_members(request, operation_selections, &entries));

    // The operations selected since then can give a box the type that its context expects, or the operand of a
    // conversion its exact type. Discovery then selects the construction or the conversion again.
    entries.extend(
        operation_selections
            .iter()
            .filter(|entry| member_with_arms(entry).is_none() && fits_types(request, &types, entry))
            .cloned(),
    );

    // The operations selected since then can give a source its exact type. Discovery then selects its iteration again.
    entries.extend(
        iteration_sources
            .iter()
            .filter(|selection| {
                types
                    .expression(selection.source())
                    .is_some_and(|source| source.ty() == selection.source_type())
            })
            .map(|selection| {
                SemanticSelectionEntry::new(selection.expression(), SemanticSelection::Iteration(selection.clone()))
            }),
    );

    let selections = match CheckedSemanticSelections::try_new(request.unit(), &types, entries) {
        Ok(selections) => selections,
        Err(error) => {
            panic!(
                "Construction of the final semantic-selection table rejected one exact relationship. in finish_expression_check, value0: {:?}",
                error
            );
        }
    };

    let literal_result = match check_literal_values(request, &types) {
        CheckerOutcome::Complete(result) => result,
        CheckerOutcome::Cancelled => return CheckerOutcome::Cancelled,
        CheckerOutcome::UpstreamFailure(error) => {
            return CheckerOutcome::UpstreamFailure(error);
        }
    };

    let (literal_values, literal_diagnostics) = literal_result.into_parts();

    CheckerOutcome::complete(
        (types, selections, literal_values),
        type_diagnostics
            .merged(&selection_diagnostics)
            .merged(&references.diagnostics)
            .merged(&literal_diagnostics),
    )
}

#[cfg(test)]
mod tests {
    use bray_bound_tree::{BoundExpressionId, BoundUnit, BoundUnitId, DeclaredValueTypeTemplates};

    use super::ExpressionCheckInput;
    use crate::CheckerUnitView;
    use crate::test_support::{TestCheckerContext, callable_entry, integer_expression_unit};
    use bray_bound_tree::ExpressionCandidateSet;

    #[test]
    #[should_panic(expected = "Semantic-selection inputs")]
    fn foreign_candidate_expressions_fail_without_partial_results() {
        let (unit, _) = literal_unit(BoundUnitId::new(91));

        let (_, foreign) = literal_unit(BoundUnitId::new(92));

        let declared = DeclaredValueTypeTemplates::new(unit.unit(), unit.key().kind(), [], [], None, None);

        let context = TestCheckerContext::new(false);
        let semantic_context = callable_entry(unit.key());

        let request = CheckerUnitView::new(&unit, &semantic_context, &context);

        let _ = ExpressionCheckInput::prepare(
            request,
            &declared,
            &[],
            &[],
            &[ExpressionCandidateSet::NotApplicable(foreign)],
        );
    }

    fn literal_unit(unit: BoundUnitId) -> (BoundUnit, BoundExpressionId) {
        let (unit, expressions) = integer_expression_unit(unit, 1);

        let [expression] = expressions.as_slice() else {
            panic!("literal unit must contain one expression");
        };

        (unit, *expression)
    }
}
