use bray_bound_tree::{BoundBlockId, BoundExpression, BoundExpressionId};
use bray_compiler_known::RepresentationRole;
use bray_symbols::{GenericArgument, TypeData, TypeId};

use super::super::array::array_length;
use super::super::box_view::{expect_of_join, view_box};
use super::super::constraints::{add_operand_expectation, contained_type};
use super::super::context::{ExpectedType, InferenceTypeId, SourcedType, TypeInferenceContext};
use super::super::dependencies::ExpressionTypeDependencies;
use super::super::region::{ExpressionTypeRegions, ResultRegionKind};
use super::super::variables::NodeVariables;
use crate::representation::{representation_type, representation_union_type, type_representation};
use crate::{CheckerRequestContext, CheckerUnitView};

pub(super) fn infer_tuple<C>(
    request: CheckerUnitView<'_, C>,
    expression_id: BoundExpressionId,
    operands: &[BoundExpressionId],
    variables: &NodeVariables<BoundExpressionId>,
    types: &ExpressionTypeDependencies,
    inference: &mut TypeInferenceContext,
) where
    C: CheckerRequestContext + ?Sized,
{
    let is_tuple = |ty| matches!(request.semantic_values().type_data(ty), TypeData::Tuple(elements) if elements.len() == operands.len());

    let expected = variables
        .get(expression_id)
        .and_then(|variable| inference.unique_matching_expectation(variable, is_tuple))
        .map(|expected| request.semantic_values().type_data(expected.ty));

    let Some(elements) = aggregate_elements(request, operands, variables, expected, inference) else {
        return;
    };

    let AggregateElements::Known(elements) = elements else {
        add_recovered_aggregate(expression_id, variables, types, inference);

        return;
    };

    let elements = elements.into_iter().map(|element| element.ty);

    let ty = request.semantic_values().intern_type(TypeData::tuple(elements)).unwrap_or_else(|error| {
        panic!(
            "The canonical semantic value store rejected a construction or lookup operation. in infer_tuple: {error:?}"
        )
    });

    add_aggregate_evidence(expression_id, ty, operands, variables, inference);
}

pub(super) fn infer_array<C>(
    request: CheckerUnitView<'_, C>,
    expression_id: BoundExpressionId,
    operands: &[BoundExpressionId],
    variables: &NodeVariables<BoundExpressionId>,
    types: &ExpressionTypeDependencies,
    inference: &mut TypeInferenceContext,
) where
    C: CheckerRequestContext + ?Sized,
{
    let Some(variable) = variables.get(expression_id) else {
        return;
    };

    let expected = expected_container_element(request, variable, inference, array_element);

    if let Some((_, element)) = expected {
        for &operand in operands {
            add_operand_expectation(request, Some(operand), Some(element), variables, inference);
        }
    } else {
        expect_type_of_known_element(request, operands, variables, types, inference);
    }

    let expected = expected.map(|(array, _)| request.semantic_values().type_data(array.ty));

    let Some(elements) = aggregate_elements(request, operands, variables, expected, inference) else {
        return;
    };

    let AggregateElements::Known(elements) = elements else {
        add_recovered_aggregate(expression_id, variables, types, inference);

        return;
    };

    // An element that never has a value does not decide the type of the others.
    let Some(&first) = elements.iter().find(|element| element.ty != types.never).or(elements.first()) else {
        return;
    };

    if let Some(&different) = elements
        .iter()
        .find(|element| element.ty != first.ty && element.ty != types.never)
    {
        inference.add_element_conflict(expression_id, first, different);

        add_recovered_aggregate(expression_id, variables, types, inference);

        return;
    }

    let element = first.ty;

    let length = array_length(request, operands.len());

    let ty = request.semantic_values().intern_type(TypeData::Array { element, length }).unwrap_or_else(|error| {
        panic!(
            "The canonical semantic value store rejected a construction or lookup operation. in infer_array: {error:?}"
        )
    });

    add_aggregate_evidence(expression_id, ty, operands, variables, inference);
}

/// Expects the type of the first element that has one of the elements that have none yet, such as literals.
fn expect_type_of_known_element<C>(
    request: CheckerUnitView<'_, C>,
    operands: &[BoundExpressionId],
    variables: &NodeVariables<BoundExpressionId>,
    types: &ExpressionTypeDependencies,
    inference: &mut TypeInferenceContext,
) where
    C: CheckerRequestContext + ?Sized,
{
    let mut evidence = |operand| {
        let variable = variables.get(operand)?;

        inference.sourced_evidence(variable)
    };

    let Some(known) = operands
        .iter()
        .find_map(|&operand| evidence(operand).filter(|known| known.ty != types.never && known.ty != types.error))
    else {
        return;
    };

    let open = operands
        .iter()
        .copied()
        .filter(|&operand| evidence(operand).is_none())
        .collect::<Vec<_>>();

    let expected = ExpectedType::of_value(known);

    for operand in open {
        add_operand_expectation(request, Some(operand), Some(expected), variables, inference);
    }
}

pub(super) fn infer_repeated_array<C>(
    request: CheckerUnitView<'_, C>,
    expression_id: BoundExpressionId,
    operands: &[BoundExpressionId],
    variables: &NodeVariables<BoundExpressionId>,
    types: &ExpressionTypeDependencies,
    inference: &mut TypeInferenceContext,
) where
    C: CheckerRequestContext + ?Sized,
{
    let [value, count] = operands else {
        return;
    };

    let Some(variable) = variables.get(expression_id) else {
        return;
    };

    let usize = representation_type(request, RepresentationRole::ScalarUsize);

    let length = types.repeated_array_lengths.get(&expression_id).copied();
    let mut is_recovered = length == Some(None);

    if let Some(variable) = variables.get(*count) {
        inference.add_expectation(variable, ExpectedType::of_place(usize));
        is_recovered |= inference.is_recovered(variable);
    }

    // The error of the count is the only one that the array gets.
    if is_recovered {
        inference.mark_recovered(variable);
    }

    let expected = expected_container_element(request, variable, inference, array_element);

    if let Some((_, element)) = expected {
        add_operand_expectation(request, Some(*value), Some(element), variables, inference);
    }

    let Some(Some(length)) = length else {
        // Cooperating constant checking supplies the count after operation selection.
        if let Some((ty, _)) = expected {
            add_aggregate_evidence(expression_id, ty.ty, operands, variables, inference);
        }

        return;
    };

    let Some(value_variable) = variables.get(*value) else {
        return;
    };

    let Some(element) = inference.evidence(value_variable) else {
        return;
    };

    let element = match expected {
        Some((_, expected)) if element == types.never || contained_type(request, expected.ty) == Some(element) => {
            expected.ty
        }
        None if element == types.never => {
            inference.add_evidence(variable, types.never, expression_id);
            return;
        }
        _ => element,
    };

    let ty = request
        .semantic_values()
        .intern_type(TypeData::Array { element, length })
        .expect("checked array components form a canonical type");

    add_aggregate_evidence(expression_id, ty, operands, variables, inference);
}

pub(super) fn infer_range<C>(
    request: CheckerUnitView<'_, C>,
    expression_id: BoundExpressionId,
    operands: &[BoundExpressionId],
    variables: &NodeVariables<BoundExpressionId>,
    types: &ExpressionTypeDependencies,
    inference: &mut TypeInferenceContext,
) where
    C: CheckerRequestContext + ?Sized,
{
    let [start, end] = operands else {
        return;
    };

    let Some(variable) = variables.get(expression_id) else {
        return;
    };

    let expected = inference.unique_matching_expectation(variable, |ty| {
        type_representation(request, ty) == Some(RepresentationRole::Range)
    });

    if let Some(range) = expected {
        let Some(element) = request.available_compiler_known_symbols().unary_representation_argument(
            request.semantic_values(),
            RepresentationRole::Range,
            range.ty,
        ) else {
            return;
        };

        let element = range.part(element);

        if let Some(start) = variables.get(*start) {
            inference.add_expectation(start, element);
        }

        if let Some(end) = variables.get(*end) {
            inference.add_expectation(end, element);
        }

        inference.add_evidence(variable, range.ty, expression_id);

        return;
    }

    let Some(start_variable) = variables.get(*start) else {
        return;
    };

    let Some(end_variable) = variables.get(*end) else {
        return;
    };

    inference.unify(start_variable, end_variable);

    let Some(element) = inference.evidence(start_variable) else {
        return;
    };

    if inference.is_recovered(start_variable) {
        add_recovered_aggregate(expression_id, variables, types, inference);

        return;
    }

    let Some(range) = request
        .available_compiler_known_symbols()
        .unary_representation_type(
            request.semantic_values(),
            RepresentationRole::Range,
            element,
        ).unwrap_or_else(|error| panic!("The canonical semantic value store rejected a construction or lookup operation. in infer_range: {error:?}"))
    else {
        panic!("A required compiler-known representation is unavailable for the selected target. in infer_range, role: {:?}", RepresentationRole::Range);
    };

    inference.add_evidence(variable, range, expression_id);
}

pub(super) fn infer_general_generator<C>(
    request: CheckerUnitView<'_, C>,
    expression_id: BoundExpressionId,
    expression: &bray_bound_tree::BoundStructuredExpression,
    variables: &NodeVariables<BoundExpressionId>,
    regions: &ExpressionTypeRegions,
    inference: &mut TypeInferenceContext,
) where
    C: CheckerRequestContext + ?Sized,
{
    let Some((variable, result_variable)) = generator_inference_variables(
        expression_id,
        expression,
        variables,
        regions,
        ResultRegionKind::GeneralGenerator,
    ) else {
        return;
    };

    if let Some((_, element)) = expected_container_element(request, variable, inference, generator_element) {
        expect_of_join(request, result_variable, element, inference);
    }

    let Some(element) = inference.evidence(result_variable) else {
        return;
    };

    let ty = request
        .semantic_values()
        .intern_type(TypeData::Generator(element)).unwrap_or_else(|error| panic!("The canonical semantic value store rejected a construction or lookup operation. in infer_general_generator: {error:?}"));

    inference.add_evidence(variable, ty, expression_id);
}

/// Each round of the construction of a value from its parts yields a value with the type of the part.
pub(super) fn infer_parts_construction<C>(
    request: CheckerUnitView<'_, C>,
    expression_id: BoundExpressionId,
    expression: &bray_bound_tree::BoundStructuredExpression,
    variables: &NodeVariables<BoundExpressionId>,
    regions: &ExpressionTypeRegions,
    inference: &mut TypeInferenceContext,
) where
    C: CheckerRequestContext + ?Sized,
{
    let kind = ResultRegionKind::PartsConstruction;

    let Some((_, yielded)) = generator_inference_variables(expression_id, expression, variables, regions, kind) else {
        return;
    };

    let [iteration] = expression.operands() else {
        panic!("a construction from parts has one iteration, not {:?}", expression.operands());
    };

    let iteration = request
        .view()
        .expression(*iteration)
        .expect("a checked expression is committed");

    // A source that isn't the parts of a value has an error of its own.
    if let Some(part) = request.view().iterated_part(iteration) {
        expect_of_join(request, yielded, ExpectedType::of_place(part), inference);
    }
}

pub(super) fn infer_catch<C>(
    request: CheckerUnitView<'_, C>,
    expression_id: BoundExpressionId,
    expression: &bray_bound_tree::BoundStructuredExpression,
    variables: &NodeVariables<BoundExpressionId>,
    block_variables: &NodeVariables<BoundBlockId>,
    types: &ExpressionTypeDependencies,
    inference: &mut TypeInferenceContext,
) where
    C: CheckerRequestContext + ?Sized,
{
    let Some(variable) = variables.get(expression_id) else {
        return;
    };

    let success = expression
        .operands()
        .first()
        .and_then(|operand| variables.get(*operand))
        .or_else(|| expression.blocks().first().and_then(|block| block_variables.get(*block)));

    let Some(success) = success else {
        return;
    };

    let expected = expected_result_success(request, variable, inference);

    if let Some(expected) = expected {
        expect_of_join(request, success, expected, inference);
    }

    let Some(success_type) = inference.evidence(success) else {
        return;
    };

    // A diverging operand satisfies the expected success type at the catch merge.
    let success_type = match expected {
        Some(expected) if success_type == types.never => expected.ty,
        _ => success_type,
    };

    let panic_report = representation_type(request, RepresentationRole::PanicReport);

    let result = representation_union_type(request, RepresentationRole::Result, [success_type, panic_report]);

    inference.add_evidence(variable, result, expression_id);
}

/// Returns the success type of the `Result` that a destination expects or declares for `variable`.
pub(super) fn expected_result_success<C>(
    request: CheckerUnitView<'_, C>,
    variable: InferenceTypeId,
    inference: &mut TypeInferenceContext,
) -> Option<ExpectedType>
where
    C: CheckerRequestContext + ?Sized,
{
    let is_result = |ty| type_representation(request, ty) == Some(RepresentationRole::Result);

    let expected = inference.unique_matching_expectation(variable, is_result).or_else(|| {
        inference
            .evidence(variable)
            .filter(|ty| is_result(*ty))
            .map(ExpectedType::of_place)
    })?;

    let data = request.semantic_values().type_data(expected.ty);

    let TypeData::Named { substitution, .. } = data else {
        return None;
    };

    let substitution = request.semantic_values().generic_substitution_data(*substitution);

    match substitution.bindings().first().map(|binding| binding.argument()) {
        Some(GenericArgument::Type(success)) => Some(expected.part(success)),
        Some(GenericArgument::Constant(_)) | None => None,
    }
}

pub(super) fn infer_array_generator<C>(
    request: CheckerUnitView<'_, C>,
    expression_id: BoundExpressionId,
    expression: &bray_bound_tree::BoundStructuredExpression,
    variables: &NodeVariables<BoundExpressionId>,
    regions: &ExpressionTypeRegions,
    types: &ExpressionTypeDependencies,
    inference: &mut TypeInferenceContext,
) where
    C: CheckerRequestContext + ?Sized,
{
    let Some((variable, result_variable)) =
        generator_inference_variables(expression_id, expression, variables, regions, ResultRegionKind::ArrayGenerator)
    else {
        return;
    };

    if let Some((ty, element)) = expected_container_element(request, variable, inference, array_element) {
        expect_of_join(request, result_variable, element, inference);
        inference.add_evidence(variable, ty.ty, expression_id);

        return;
    }

    let Some(element) = inference.evidence(result_variable) else {
        return;
    };

    let Some(length) = generator_source_array_length(request, expression, variables, inference) else {
        return;
    };

    let ty = request
        .semantic_values()
        .intern_type(TypeData::Array { element, length }).unwrap_or_else(|error| panic!("The canonical semantic value store rejected a construction or lookup operation. in infer_array_generator: {error:?}"));

    add_aggregate_evidence(expression_id, ty, expression.operands(), variables, inference);

    if inference.is_recovered(result_variable) {
        add_recovered_aggregate(expression_id, variables, types, inference);
    }
}

/// Returns the type that the context expects of a container, and of its elements.
pub(super) fn expected_container_element<C>(
    request: CheckerUnitView<'_, C>,
    variable: InferenceTypeId,
    inference: &mut TypeInferenceContext,
    element: fn(&TypeData) -> Option<TypeId>,
) -> Option<(ExpectedType, ExpectedType)>
where
    C: CheckerRequestContext + ?Sized,
{
    let element = |ty| element(request.semantic_values().type_data(ty));
    let container = inference.unique_matching_expectation(variable, |ty| element(ty).is_some())?;

    element(container.ty).map(|element| (container, container.part(element)))
}

const fn generator_element(data: &TypeData) -> Option<TypeId> {
    match data {
        TypeData::Generator(element) => Some(*element),
        _ => None,
    }
}

const fn array_element(data: &TypeData) -> Option<TypeId> {
    match data {
        TypeData::Array { element, .. } => Some(*element),
        _ => None,
    }
}

fn generator_inference_variables(
    expression_id: BoundExpressionId,
    expression: &bray_bound_tree::BoundStructuredExpression,
    variables: &NodeVariables<BoundExpressionId>,
    regions: &ExpressionTypeRegions,
    kind: ResultRegionKind,
) -> Option<(InferenceTypeId, InferenceTypeId)> {
    let variable = variables.get(expression_id)?;

    let result = regions
        .result(expression.origin().source_anchor())
        .filter(|region| region.owner() == expression_id && region.kind() == kind)?;

    Some((variable, result.variable()))
}

fn generator_source_array_length<C>(
    request: CheckerUnitView<'_, C>,
    expression: &bray_bound_tree::BoundStructuredExpression,
    variables: &NodeVariables<BoundExpressionId>,
    inference: &mut TypeInferenceContext,
) -> Option<bray_symbols::ConstantTermId>
where
    C: CheckerRequestContext + ?Sized,
{
    let iteration = expression.operands().first().copied()?;

    let Some(BoundExpression::Generator(iteration)) = request.view().expression(iteration) else {
        return None;
    };

    let source = variables.get(iteration.source())?;

    let source = inference.evidence(source)?;

    let data = request.semantic_values().type_data(source);

    match data {
        TypeData::Array { length, .. } => Some(*length),
        _ => None,
    }
}

/// Returns the types of the elements of a tuple or an array. A value of type `T` is an element of type `T?` where the
/// expected type of the whole says so.
fn aggregate_elements<C>(
    request: CheckerUnitView<'_, C>,
    operands: &[BoundExpressionId],
    variables: &NodeVariables<BoundExpressionId>,
    expected: Option<&TypeData>,
    inference: &mut TypeInferenceContext,
) -> Option<AggregateElements>
where
    C: CheckerRequestContext + ?Sized,
{
    let mut elements = Vec::with_capacity(operands.len());

    for (position, operand) in operands.iter().enumerate() {
        let variable = variables.get(*operand)?;

        if inference.is_recovered(variable) {
            return Some(AggregateElements::Recovered);
        }

        view_box(request, variable, inference);

        let mut element = inference.sourced_evidence(variable)?;

        if let Some(place) = expected.and_then(|expected| expected.element(position))
            && contained_type(request, place) == Some(element.ty)
        {
            element.ty = place;
        }

        elements.push(element);
    }

    Some(AggregateElements::Known(elements))
}

enum AggregateElements {
    Known(Vec<SourcedType>),
    Recovered,
}

fn add_recovered_aggregate(
    expression: BoundExpressionId,
    variables: &NodeVariables<BoundExpressionId>,
    types: &ExpressionTypeDependencies,
    inference: &mut TypeInferenceContext,
) {
    let Some(variable) = variables.get(expression) else {
        return;
    };

    inference.add_evidence(variable, types.error, expression);
    inference.mark_recovered(variable);
}

fn add_aggregate_evidence(
    expression_id: BoundExpressionId,
    ty: TypeId,
    operands: &[BoundExpressionId],
    variables: &NodeVariables<BoundExpressionId>,
    inference: &mut TypeInferenceContext,
) {
    let Some(variable) = variables.get(expression_id) else {
        return;
    };

    let recovered = operands
        .iter()
        .any(|operand| variables.get(*operand).is_none_or(|operand| inference.is_recovered(operand)));

    inference.derive_evidence(variable, ty, expression_id);

    if recovered {
        inference.mark_recovered(variable);
    }
}
