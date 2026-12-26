use std::collections::{BTreeMap, BTreeSet};

use bray_bound_tree::{
    BoundExpression, BoundExpressionId, DeclaredValueTypeConstraintKind, DeclaredValueTypeEvidence,
    DeclaredValueTypeTemplates, DeclaredValueTypeTerm,
};
use bray_diagnostics::DiagnosticBag;
use bray_symbols::TypeId;

use super::template::{TemplateResolution, resolve_type_template};
use crate::typing::inference::{SessionProgress, inferred_byte_array_type, inferred_byte_arrays};
use crate::{
    CheckerQueryError, CheckerRequestContext, CheckerUnitView, ExpressionTypeEvidence, ExpressionTypeExpectation,
    ExpressionTypeInput, NestedCallableEvidence,
};

pub(super) struct PreparedDeclaredTypes {
    pub(super) input: ExpressionTypeInput,
    pub(super) deferred: BTreeSet<BoundExpressionId>,
    /// The initializers that give a `bytes` variable its length.
    pub(super) byte_arrays: Vec<BoundExpressionId>,
    pub(super) unsupported_callable_result: bool,
    pub(super) diagnostics: DiagnosticBag,
}

/// The terms of a unit, in groups that have the same type.
struct TypeTermComponents {
    /// Every term, in order.
    terms: Vec<DeclaredValueTypeTerm>,
    /// For each term, another one of its group. Following them leads to the one that stands for the group.
    parents: Vec<usize>,
}

impl TypeTermComponents {
    /// Puts each term into a group of its own.
    fn new(declared: &DeclaredValueTypeTemplates) -> Self {
        let evidence = declared.evidence().iter().map(DeclaredValueTypeEvidence::term);

        let constraints = declared
            .constraints()
            .iter()
            .flat_map(|constraint| [constraint.left(), constraint.right()]);

        let mut terms = evidence.chain(constraints).collect::<Vec<_>>();

        terms.sort_unstable();
        terms.dedup();

        let parents = (0..terms.len()).collect();

        Self { terms, parents }
    }

    /// Returns the position of the term that stands for the group of a term.
    fn group(&mut self, term: DeclaredValueTypeTerm) -> usize {
        let index = self.terms.binary_search(&term).expect("the groups have every term of the unit");

        self.group_at(index)
    }

    fn group_at(&mut self, mut index: usize) -> usize {
        while self.parents[index] != index {
            // Skipping every other step keeps the paths short.
            self.parents[index] = self.parents[self.parents[index]];
            index = self.parents[index];
        }

        index
    }

    /// Joins the groups of two terms.
    fn union(&mut self, left: DeclaredValueTypeTerm, right: DeclaredValueTypeTerm) {
        let left = self.group(left);
        let right = self.group(right);

        self.parents[left.max(right)] = left.min(right);
    }
}

pub(super) fn prepare_declared_types<C>(
    request: CheckerUnitView<'_, C>,
    declared: &DeclaredValueTypeTemplates,
    nested_callables: &[NestedCallableEvidence],
    function_types: &[(BoundExpressionId, TypeId)],
) -> Result<SessionProgress<PreparedDeclaredTypes>, CheckerQueryError<C::UpstreamError>>
where
    C: CheckerRequestContext + ?Sized,
{
    if request.is_cancelled() {
        return Ok(SessionProgress::Cancelled);
    }

    let mut components = TypeTermComponents::new(declared);
    let mut diagnostics = DiagnosticBag::new();

    for constraint in declared.constraints() {
        if constraint.kind() != DeclaredValueTypeConstraintKind::Initializer {
            components.union(constraint.left(), constraint.right());
        }
    }

    let mut component_types = BTreeMap::<usize, BTreeSet<TypeId>>::new();
    let mut unsupported = BTreeSet::new();

    for evidence in declared.evidence() {
        if request.is_cancelled() {
            return Ok(SessionProgress::Cancelled);
        }

        let group = components.group(evidence.term());

        match resolve_type_template(request, evidence.template(), &mut diagnostics)? {
            TemplateResolution::Resolved(ty) => {
                component_types.entry(group).or_default().insert(ty);
            }
            TemplateResolution::Unsupported => {
                unsupported.insert(group);
            }
        }
    }

    let mut expectations = Vec::new();
    let mut inferred_initializers = Vec::new();

    // A stated type is what the initializer has to fit, and the initializer keeps its own type. Without a stated type,
    // the two are equal.
    for constraint in declared
        .constraints()
        .iter()
        .filter(|constraint| constraint.kind() == DeclaredValueTypeConstraintKind::Initializer)
    {
        let (expression, target) = match (constraint.left(), constraint.right()) {
            (DeclaredValueTypeTerm::Expression(expression), target) => (expression, target),
            (target, DeclaredValueTypeTerm::Expression(expression)) => (expression, target),
            _ => {
                inferred_initializers.push((constraint.left(), constraint.right()));
                continue;
            }
        };

        if let Some(types) = component_types.get(&components.group(target)) {
            expectations.extend(types.iter().copied().map(|ty| ExpressionTypeExpectation::new(expression, ty)));
        } else {
            inferred_initializers.push((constraint.left(), constraint.right()));
        }
    }

    let byte_arrays = inferred_byte_arrays(request);

    expectations.extend(byte_arrays.iter().filter_map(|initializer| {
        let ty = inferred_byte_array_type(request, *initializer)?;

        Some(ExpressionTypeExpectation::new(*initializer, ty))
    }));

    for (left, right) in inferred_initializers {
        components.union(left, right);
    }

    // Close inferred aliases once, reusing the types already resolved above.
    let mut inferred_types = BTreeMap::<usize, BTreeSet<TypeId>>::new();

    for (group, types) in component_types {
        inferred_types.entry(components.group_at(group)).or_default().extend(types);
    }

    let component_types = inferred_types;

    let unsupported = unsupported
        .into_iter()
        .map(|group| components.group_at(group))
        .collect::<BTreeSet<_>>();

    let mut deferred = BTreeSet::new();
    let mut evidence = Vec::new();
    let mut box_storage_policies = Vec::new();

    for index in 0..components.terms.len() {
        let term = components.terms[index];

        let expression = match term {
            DeclaredValueTypeTerm::Expression(expression) | DeclaredValueTypeTerm::BoxStoragePolicy(expression) => {
                expression
            }
            _ => continue,
        };

        let group = components.group_at(index);

        if unsupported.contains(&group) {
            deferred.insert(expression);

            continue;
        }

        if matches!(term, DeclaredValueTypeTerm::BoxStoragePolicy(_)) {
            box_storage_policies.extend(
                component_types
                    .get(&group)
                    .into_iter()
                    .flat_map(|types| types.iter().copied())
                    .map(|ty| (expression, ty)),
            );

            continue;
        }

        evidence.extend(
            component_types
                .get(&group)
                .into_iter()
                .flat_map(|types| types.iter().copied())
                .map(|ty| ExpressionTypeEvidence::new(expression, ty)),
        );
    }

    let mut own_types = function_types.to_vec();

    for lambda in nested_callables {
        match resolve_type_template(request, lambda.callable_type(), &mut diagnostics)? {
            TemplateResolution::Resolved(ty) => own_types.push((lambda.expression(), ty)),
            TemplateResolution::Unsupported => {
                deferred.insert(lambda.expression());
            }
        }
    }

    let mut input = ExpressionTypeInput::new()
        .with_evidence(evidence)
        .with_own_types(own_types)
        .with_box_storage_policies(box_storage_policies)
        .with_expectations(expectations);

    let mut unsupported_callable_result = false;

    if let Some(result) = declared.callable_result() {
        match resolve_type_template(request, result, &mut diagnostics)? {
            TemplateResolution::Resolved(result) => {
                input = input.with_callable_result_type(result);
            }
            TemplateResolution::Unsupported => unsupported_callable_result = true,
        }
    }

    Ok(SessionProgress::Complete(PreparedDeclaredTypes {
        input,
        deferred,
        byte_arrays,
        unsupported_callable_result,
        diagnostics,
    }))
}

pub(super) fn defer_return_operands<C>(
    request: CheckerUnitView<'_, C>,
    expressions: &[BoundExpressionId],
    deferred: &mut BTreeSet<BoundExpressionId>,
) where
    C: CheckerRequestContext + ?Sized,
{
    for &expression in expressions {
        let Some(BoundExpression::ControlTransfer(transfer)) = request.view().expression(expression) else {
            continue;
        };

        if transfer.kind() == bray_bound_tree::BoundControlTransferKind::Return
            && let Some(operand) = transfer.operand()
        {
            deferred.insert(operand);
        }
    }
}
