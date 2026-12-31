use std::collections::{BTreeMap, BTreeSet};

use bray_bound_tree::{
    AnyBoundNodeId, BoundBlockId, BoundExpression, BoundExpressionId, BoundReferenceTarget,
    BoundStructuredExpressionKind, CheckedExpressionTypes, ExpressionTypeEntry, ExpressionTypeResult,
    ExpressionTypeStatus, SelectedOperation, SemanticSelection,
};
use bray_symbols::{TypeData, TypeId};

use crate::constant::parse_byte_string;
use crate::representation::representation_type;
use crate::{CheckerRequestContext, CheckerUnitView};

use super::array::array_length;
use super::box_view::box_views;
use super::conflict::TypeConflicts;
use super::constraints::{
    add_expectations, add_intrinsic_constraints, add_relationship_constraints, add_semantic_context_constraints,
    contained_type, is_lambda,
};
use super::context::{SourcedType, TypeInferenceContext};
use super::dependencies::ExpressionTypeDependencies;
use super::literal::AdaptableLiterals;
use super::open_call::{
    CallProgress, calls_without_open_call, innermost_open_call_contents, open_calls_with_known_arguments,
};
use super::propagation::propagate_dynamic_constraints;
use super::region::{ExpressionTypeRegions, initialize_expression_type_regions};
use super::values::given_values;
use super::variables::NodeVariables;
use super::{ExpressionTypeEvidence, ExpressionTypeExpectation, ExpressionTypeInput};

pub(crate) enum SessionProgress<T> {
    Complete(T),
    Cancelled,
}

impl<T> SessionProgress<T> {
    pub(crate) const fn is_cancelled(&self) -> bool {
        matches!(self, Self::Cancelled)
    }

    pub(crate) fn into_value(self) -> Option<T> {
        match self {
            Self::Complete(value) => Some(value),
            Self::Cancelled => None,
        }
    }
}

pub(super) struct FinishedExpressionTypes {
    pub(super) results: Vec<(BoundExpressionId, ExpressionTypeResult)>,
    /// The expressions whose box becomes a box of a trait view in its place, each with the type of that view.
    pub(super) box_views: Vec<(BoundExpressionId, TypeId)>,
    pub(super) conflicts: TypeConflicts,
    pub(super) unresolved: Vec<BoundExpressionId>,
    pub(super) callable_result_type: Option<TypeId>,
    /// Each `none` with the type of its place, which has no `?`.
    pub(super) absences: Vec<(BoundExpressionId, TypeId)>,
    /// The types that functions and lambdas have by themselves, which can differ from their results.
    pub(super) own_types: BTreeMap<BoundExpressionId, TypeId>,
}

/// Mutable checker-local state shared with operation selection before publication.
pub(crate) struct ExpressionTypeSession<'view, C>
where
    C: CheckerRequestContext + ?Sized,
{
    request: CheckerUnitView<'view, C>,
    variables: NodeVariables<BoundExpressionId>,
    block_variables: NodeVariables<BoundBlockId>,
    literals: AdaptableLiterals,
    regions: ExpressionTypeRegions,
    types: ExpressionTypeDependencies,
    inference: TypeInferenceContext,
    calls: CallProgress,
    callable_result_type: Option<TypeId>,
    /// The revision that the last propagation started from. It changes nothing more when the revision is still the same.
    propagated: Option<u64>,
}

impl<'view, C> ExpressionTypeSession<'view, C>
where
    C: CheckerRequestContext + ?Sized,
{
    pub(crate) fn begin(
        request: CheckerUnitView<'view, C>,
        selections: &[bray_bound_tree::SemanticSelectionEntry],
    ) -> SessionProgress<Self> {
        if request.is_cancelled() {
            return SessionProgress::Cancelled;
        }

        let nodes = collect_nodes(request);

        let types = ExpressionTypeDependencies::new(request, selections);
        let mut inference = TypeInferenceContext::new(types.error, types.never);
        let mut variables = NodeVariables::default();
        let mut block_variables = NodeVariables::default();

        initialize_expression_variables(request, &nodes.expressions, &types, &mut variables, &mut inference);

        for entry in selections {
            if let Some(variable) = variables.get(entry.expression())
                && matches!(
                    entry.selection(),
                    SemanticSelection::Operation(SelectedOperation::Member(target)) if target.is_callable_declaration()
                )
            {
                inference.mark_function_name(variable);
            }
        }

        initialize_non_value_expressions(&nodes.non_value_expressions, &variables, types.error, &mut inference);

        initialize_block_variables(request, &nodes.blocks, &mut block_variables, &mut inference);

        let block_owners = crate::unit::expression_block_owners(request, nodes.expressions.iter().copied());

        let regions =
            initialize_expression_type_regions(request, &variables, &block_variables, block_owners, &mut inference);

        add_relationship_constraints(request, &variables, &block_variables, &regions, &types, &mut inference);

        add_semantic_context_constraints(request, &variables, types.boolean, &mut inference);

        let literals = AdaptableLiterals::collect(request, &variables);

        SessionProgress::Complete(Self {
            request,
            literals,
            variables,
            block_variables,
            regions,
            types,
            inference,
            calls: CallProgress::default(),
            callable_result_type: None,
            propagated: None,
        })
    }

    pub(crate) fn apply_input(&mut self, input: &ExpressionTypeInput) {
        self.apply_input_replacing_evidence(input, &BTreeSet::new())
    }

    pub(crate) fn apply_input_replacing_evidence(
        &mut self,
        input: &ExpressionTypeInput,
        replacements: &BTreeSet<BoundExpressionId>,
    ) {
        for &(expression, policy) in input.box_storage_policies() {
            assert!(
                matches!(self.request.view().expression(expression), Some(BoundExpression::BoxConstruction(construction)) if construction.policy().is_some()),
                "box policy input must describe an explicit box policy at {expression:?}"
            );

            let previous = self.types.box_storage_policies.insert(expression, policy);

            assert!(
                previous.is_none_or(|previous| previous == policy),
                "box policy for {expression:?} must not change during type inference"
            );
        }

        for &(expression, ty) in input.own_types() {
            self.inference.set_own_type(expression, ty);
        }

        // These say more about the types without a new revision.
        self.propagated = None;

        self.types
            .repeated_array_lengths
            .extend(input.repeated_array_lengths().iter().copied());

        let mut applied_replacements = BTreeSet::new();

        for evidence in input.evidence() {
            if replacements.contains(&evidence.expression()) && applied_replacements.insert(evidence.expression()) {
                self.replace_evidence(evidence.expression(), evidence.ty());
            } else {
                self.apply_evidence(*evidence);
            }
        }

        for expectation in input.expectations() {
            self.add_expectation(expectation.expression(), expectation.ty());
        }

        if let Some(result_type) = input.callable_result_type() {
            self.add_return_expectations(result_type);
            self.callable_result_type = Some(result_type);
        }
    }

    pub(crate) fn add_evidence(&mut self, expression: BoundExpressionId, ty: TypeId) {
        let Some(variable) = self.variables.get(expression) else {
            panic!("expression {:?} must have a committed node and inference input", expression);
        };

        self.inference.add_evidence(variable, ty, expression);
    }

    /// Forgets the type that an expression gave itself.
    pub(crate) fn forget_evidence(&mut self, expression: BoundExpressionId) {
        let Some(variable) = self.variables.get(expression) else {
            panic!("expression {:?} must have a committed node and inference input", expression);
        };

        self.inference.forget_derived_evidence(variable, expression);
    }

    fn replace_evidence(&mut self, expression: BoundExpressionId, ty: TypeId) {
        let Some(variable) = self.variables.get(expression) else {
            panic!("expression {:?} must have a committed node and inference input", expression);
        };

        self.inference.replace_evidence(variable, ty, expression);
    }

    fn apply_evidence(&mut self, evidence: ExpressionTypeEvidence) {
        if self
            .expression_type(evidence.expression())
            .is_some_and(|current| current.ty() == evidence.ty() && !current.is_recovered())
        {
            return;
        }

        self.add_evidence(evidence.expression(), evidence.ty())
    }

    pub(crate) fn add_expectation(&mut self, expression: BoundExpressionId, ty: TypeId) {
        add_expectations(
            self.request,
            [ExpressionTypeExpectation::new(expression, ty)],
            &self.variables,
            &mut self.inference,
        );
    }

    pub(crate) fn expression_type(&mut self, expression: BoundExpressionId) -> Option<ExpressionTypeResult> {
        let variable = self.variables.get(expression)?;

        self.inference.result(variable)
    }

    pub(crate) fn unique_matching_expectation(
        &mut self,
        expression: BoundExpressionId,
        is_match: impl FnMut(TypeId) -> bool,
    ) -> Option<TypeId> {
        let variable = self.variables.get(expression)?;

        self.inference
            .unique_matching_expectation(variable, is_match)
            .map(|expected| expected.ty)
    }

    /// Returns the types that the expressions have so far. A receiver has the type that its own check gave it before this
    /// check comes to it, so that the calls of a chain such as `a.b().c().d()` don't wait for each other.
    pub(crate) fn preview(&mut self) -> CheckedExpressionTypes {
        let views = box_views(self.request, &self.variables, &mut self.inference);

        let entries = self.variables.iter().map(|(expression, variable)| {
            let result = self
                .inference
                .result(variable)
                .or_else(|| {
                    let ty = self
                        .inference
                        .shown_own_type(expression)
                        .or_else(|| self.request.known_types()?.receiver(expression))?;

                    Some(ExpressionTypeResult::new(ty, ExpressionTypeStatus::Valid))
                })
                .unwrap_or_else(|| ExpressionTypeResult::new(self.types.error, ExpressionTypeStatus::Recovered));

            let result = views
                .get(&expression)
                .map_or(result, |(viewed, _)| ExpressionTypeResult::new(*viewed, result.status()));

            ExpressionTypeEntry::new(expression, result)
        });

        let types = CheckedExpressionTypes::new(self.request.view().unit(), self.request.view().kind(), entries)
            .with_box_views(views.iter().map(|(expression, (_, view))| (*expression, *view)))
            .with_flexible_callables(self.inference.own_types().keys().copied());

        match self.callable_result_type {
            Some(ty) => types.with_callable_result_type(ty),
            None => types,
        }
    }

    pub(crate) fn revision(&self) -> u64 {
        self.inference.revision() + self.calls.revision()
    }

    /// Whether the arguments of a call never get a type that they don't have by now.
    pub(crate) fn is_final(&self, call: BoundExpressionId) -> bool {
        self.calls.is_final(call)
    }

    pub(crate) fn expressions(&self) -> &[BoundExpressionId] {
        self.variables.nodes()
    }

    pub(crate) fn propagate(&mut self) -> SessionProgress<()> {
        // A literal takes the type that its place expects before the two are compared.
        self.literals.adapt(self.request, &mut self.inference);

        while self.propagated != Some(self.inference.revision()) {
            if self.request.is_cancelled() {
                return SessionProgress::Cancelled;
            }

            self.propagated = Some(self.inference.revision());

            propagate_dynamic_constraints(
                self.request,
                &self.variables,
                &self.block_variables,
                &self.regions,
                &self.types,
                &mut self.inference,
            );

            self.literals.adapt(self.request, &mut self.inference);
        }

        SessionProgress::Complete(())
    }

    /// Gives the next expressions that nothing expects a type for their default types.
    ///
    /// The caller propagates the new types and asks again until the revision stays the same.
    pub(crate) fn apply_next_defaults(&mut self) {
        // A call can choose its candidate and its generic arguments from what its arguments are by themselves. It then
        // gives them their types, which can differ from their own, and can give a literal its type.
        if self.inference.show_own_types() || self.apply_own_lambda_types() {
            return;
        }

        let mut defaults = self.literals.untyped(&mut self.inference);
        let mut open_calls = BTreeSet::new();

        for (expression, variable) in self.variables.iter() {
            if matches!(self.request.view().expression(expression), Some(BoundExpression::Call(_)))
                && self.inference.evidence(variable).is_none()
            {
                open_calls.insert(expression);
            }
        }

        // What a final call selects is known by now.
        if self.calls.fail_final_calls(&open_calls) {
            return;
        }

        if defaults.is_empty() {
            open_calls.retain(|call| !self.calls.is_final(*call));

            if open_calls.is_empty() {
                self.apply_own_argument_types();
            } else {
                let calls = calls_without_open_call(self.request, &open_calls);

                self.calls.make_final(calls);
            }

            return;
        }

        let waiting = open_calls.iter().copied().filter(|call| !self.calls.is_final(*call));

        let known = open_calls_with_known_arguments(self.request, &waiting.collect(), |expression| {
            // A call that selects nothing has no type, and neither has its callee.
            let view = self.request.view();
            let callee_of = view.expression_parent(expression).filter(|_| view.is_callee(expression));

            self.variables
                .get(expression)
                .is_none_or(|variable| self.inference.evidence(variable).is_some())
                || self.calls.has_failed(callee_of.unwrap_or(expression))
        });

        if !known.is_empty() {
            self.calls.make_final(known);

            return;
        }

        if !open_calls.is_empty() {
            let contents = innermost_open_call_contents(self.request, &open_calls, &defaults);

            if !contents.is_empty() {
                defaults = contents;
            }
        }

        self.literals.apply_defaults(&defaults, &self.types, &mut self.inference);
    }

    /// Whether an expression has no type because of an error in it.
    pub(crate) fn has_only_error(&mut self, expression: BoundExpressionId) -> bool {
        self.variables.get(expression).is_some_and(|variable| {
            self.inference.is_recovered(variable)
                && self.inference.evidence(variable).is_none_or(|ty| ty == self.types.error)
        })
    }

    pub(crate) fn mark_recovered(&mut self, expression: BoundExpressionId) {
        if let Some(variable) = self.variables.get(expression) {
            self.inference.mark_recovered(variable);
        }
    }

    /// Whether an expression has no type because a call that gives its value selected no candidate.
    pub(crate) fn lacks_call_type(&mut self, expression: BoundExpressionId) -> bool {
        given_values(self.request.view(), expression).into_iter().any(|value| {
            self.calls.has_failed(value)
                && self
                    .variables
                    .get(value)
                    .is_some_and(|variable| self.inference.evidence(variable).is_none())
        })
    }

    fn apply_own_lambda_types(&mut self) -> bool {
        let request = self.request;

        self.apply_own_types(|expression| is_lambda(request, expression))
    }

    /// Gives each function among the arguments of calls its own type when no parameter gave it one, so that an error
    /// is about the call. Elsewhere a function needs an expected type.
    fn apply_own_argument_types(&mut self) {
        let arguments = self
            .expressions()
            .iter()
            .filter_map(|expression| match self.request.view().expression(*expression) {
                Some(BoundExpression::Call(call)) => Some(call.arguments()),
                _ => None,
            })
            .flatten()
            .flat_map(|argument| given_values(self.request.view(), argument.expression()))
            .collect::<BTreeSet<_>>();

        self.apply_own_types(|expression| arguments.contains(&expression));
    }

    /// Gives each selected expression that still has no type its own type, and returns whether there was one.
    fn apply_own_types(&mut self, is_selected: impl Fn(BoundExpressionId) -> bool) -> bool {
        let before = self.inference.revision();

        for (expression, variable) in self.variables.iter() {
            if let Some(own) = self.inference.own_type(expression)
                && self.inference.evidence(variable).is_none()
                && is_selected(expression)
            {
                self.inference.add_evidence(variable, own, expression);
            }
        }

        self.inference.revision() != before
    }

    /// Ends the inference with a type or an error for each expression.
    pub(super) fn finish(mut self) -> SessionProgress<FinishedExpressionTypes> {
        let absences = self.reject_absences();

        // The error of a `none` explains why the expressions around it have no type.
        if self.propagate().is_cancelled() {
            return SessionProgress::Cancelled;
        }

        let own_types = self.inference.take_own_types();

        let views = box_views(self.request, &self.variables, &mut self.inference);

        let (mut results, conflicts, unresolved) =
            self.inference.finish(&self.variables, |ty| contained_type(self.request, ty));

        for (expression, result) in &mut results {
            if let Some((viewed, _)) = views.get(expression) {
                *result = ExpressionTypeResult::new(*viewed, result.status());
            }
        }

        SessionProgress::Complete(FinishedExpressionTypes {
            results,
            box_views: views.into_iter().map(|(expression, (_, view))| (expression, view)).collect(),
            conflicts,
            unresolved,
            absences,
            callable_result_type: self.callable_result_type,
            own_types,
        })
    }

    /// Gives each `none` whose place has a type without `?` the error type, and returns it with the type of the place.
    fn reject_absences(&mut self) -> Vec<(BoundExpressionId, TypeId)> {
        let mut absences = Vec::new();

        for (expression, variable) in self.variables.iter() {
            let is_absence = matches!(
                self.request.view().expression(expression),
                Some(BoundExpression::Structured(structured))
                    if structured.kind() == BoundStructuredExpressionKind::Absence
            );

            if !is_absence {
                continue;
            }

            if self.inference.evidence(variable).is_some() {
                continue;
            }

            let Some(expected) = self.inference.unique_expectation(variable) else {
                continue;
            };

            // A type with an error was reported where it is written.
            if expected.ty != self.types.error {
                absences.push((expression, expected.ty));
            }

            self.inference.add_evidence(variable, self.types.error, expression);
        }

        absences
    }

    fn add_return_expectations(&mut self, result_type: TypeId) {
        for index in 0..self.expressions().len() {
            let expression = self.expressions()[index];

            let Some(bray_bound_tree::BoundExpression::ControlTransfer(transfer)) =
                self.request.view().expression(expression)
            else {
                continue;
            };

            if transfer.kind() != bray_bound_tree::BoundControlTransferKind::Return {
                continue;
            }

            match transfer.operand() {
                Some(operand) => self.add_expectation(operand, result_type),
                None if result_type != self.types.unit => {
                    let Some(variable) = self.variables.get(expression) else {
                        continue;
                    };

                    let unit = SourcedType { site: expression.into(), ty: self.types.unit };

                    self.inference.add_place_conflict(unit, result_type);

                    self.inference.mark_recovered(variable);
                }
                None => {}
            }
        }
    }
}

struct CollectedNodes {
    expressions: Vec<BoundExpressionId>,
    non_value_expressions: Vec<BoundExpressionId>,
    blocks: Vec<BoundBlockId>,
}

fn collect_nodes<C>(request: CheckerUnitView<'_, C>) -> CollectedNodes
where
    C: CheckerRequestContext + ?Sized,
{
    let mut expressions = BTreeSet::new();
    let mut non_value_expressions = BTreeSet::new();
    let mut blocks = BTreeSet::new();

    for node in request.nodes() {
        match node {
            AnyBoundNodeId::Expression(id) => {
                expressions.insert(id);

                if let Some(bray_bound_tree::BoundExpression::StructConstruction(construction)) =
                    request.view().expression(id)
                    && let Some(head) = construction.head()
                {
                    non_value_expressions.insert(head);
                }
            }
            AnyBoundNodeId::Block(id) => {
                blocks.insert(id);
            }
            AnyBoundNodeId::Pattern(_) | AnyBoundNodeId::CallableBody(_) => {}
        }
    }

    CollectedNodes {
        expressions: expressions.into_iter().collect(),
        non_value_expressions: non_value_expressions.into_iter().collect(),
        blocks: blocks.into_iter().collect(),
    }
}

fn initialize_non_value_expressions(
    expressions: &[BoundExpressionId],
    variables: &NodeVariables<BoundExpressionId>,
    error: TypeId,
    inference: &mut TypeInferenceContext,
) {
    for expression in expressions {
        let Some(variable) = variables.get(*expression) else {
            continue;
        };

        inference.add_evidence(variable, error, *expression);
        inference.mark_recovered(variable);
    }
}

fn initialize_expression_variables<C>(
    request: CheckerUnitView<'_, C>,
    expressions: &[BoundExpressionId],
    types: &ExpressionTypeDependencies,
    variables: &mut NodeVariables<BoundExpressionId>,
    inference: &mut TypeInferenceContext,
) where
    C: CheckerRequestContext + ?Sized,
{
    for &expression in expressions {
        let Some(bound) = request.view().expression(expression) else {
            panic!("expression {:?} must have a committed node and inference input", expression);
        };

        let Some(variable) = inference.fresh(bound.is_recovered()) else {
            panic!(
                "One unit contains more expression variables than the checker can identify compactly. in initialize_expression_variables"
            );
        };

        variables.push(expression, variable);

        if let Some(ty) = request.finished_receiver(expression) {
            inference.add_evidence(variable, ty, expression);

            continue;
        }

        if names_function(bound) {
            inference.mark_function_name(variable);
        }

        if let Some(ty) = intrinsic_expression_type(bound) {
            inference.add_evidence(variable, ty, expression);
        }

        add_intrinsic_constraints(bound, expression, variable, types, inference);

        if let BoundExpression::Literal(literal) = bound
            && literal.kind() == bray_bound_tree::BoundLiteralKind::ByteString
            && !bound.is_recovered()
        {
            let source = request.source(literal.origin().source_anchor());

            let spelling = source.text_for_range(literal.spelling_range()).unwrap_or_else(|| {
                panic!(
                    "byte literal {:?} has an invalid source range {:?}",
                    expression,
                    literal.spelling_range()
                )
            });

            let bytes = parse_byte_string(spelling)
                .unwrap_or_else(|error| panic!("lexed byte literal {:?} must decode: {error:?}", expression));

            let element = representation_type(request, bray_compiler_known::RepresentationRole::ScalarU8);

            let length = array_length(request, bytes.len());

            let ty = request
                .semantic_values()
                .intern_type(TypeData::Array { element, length }).unwrap_or_else(|error| panic!("The canonical semantic value store rejected a construction or lookup operation. in initialize_expression_variables: {error:?}"));

            inference.add_evidence(variable, ty, expression);
        }
    }
}

fn names_function(expression: &BoundExpression) -> bool {
    let BoundExpression::Name(name) = expression else {
        return false;
    };

    let BoundReferenceTarget::Surface(symbol) = name.target() else {
        return false;
    };

    bray_symbols::CallableDefinitionId::try_new(symbol).is_some()
        || matches!(symbol, bray_symbols::AnySymbolId::CallableOverload(_))
}

fn intrinsic_expression_type(expression: &BoundExpression) -> Option<TypeId> {
    match expression {
        // The declared types of the unit say what `Self` stands for in the type of a parameter.
        BoundExpression::Name(name)
            if matches!(
                name.target(),
                bray_bound_tree::BoundReferenceTarget::Entry(_)
                    | bray_bound_tree::BoundReferenceTarget::Surface(
                        bray_symbols::AnySymbolId::ReceiverParameter(_)
                            | bray_symbols::AnySymbolId::CallableParameter(_)
                            | bray_symbols::AnySymbolId::PredicateParameter(_)
                    )
            ) =>
        {
            None
        }
        _ => expression.ty(),
    }
}

fn initialize_block_variables<C>(
    request: CheckerUnitView<'_, C>,
    blocks: &[BoundBlockId],
    variables: &mut NodeVariables<BoundBlockId>,
    inference: &mut TypeInferenceContext,
) where
    C: CheckerRequestContext + ?Sized,
{
    for &block in blocks {
        let Some(bound) = request.view().block(block) else {
            panic!(
                "bound node {:?} must belong to the committed tree and checked inputs",
                AnyBoundNodeId::from(block)
            );
        };

        let Some(variable) = inference.fresh(bound.is_recovered()) else {
            panic!(
                "One unit contains more expression variables than the checker can identify compactly. in initialize_block_variables"
            );
        };

        variables.push(block, variable);
    }
}
