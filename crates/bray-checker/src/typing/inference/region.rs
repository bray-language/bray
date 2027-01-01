use std::collections::BTreeMap;

use bray_bound_tree::{
    AnyBoundNodeId, BoundBlockId, BoundExpression, BoundExpressionId, BoundStructuredExpressionKind,
};
use bray_declarations::SyntaxAnchor;

use crate::{CheckerRequestContext, CheckerUnitView};

use super::context::{InferenceTypeId, TypeInferenceContext};
use super::variables::NodeVariables;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ResultRegionKind {
    SingleYield,
    ArrayGenerator,
    GeneralGenerator,
    PartsConstruction,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct ResultRegion {
    owner: BoundExpressionId,
    variable: InferenceTypeId,
    kind: ResultRegionKind,
}

impl ResultRegion {
    pub(super) const fn owner(self) -> BoundExpressionId {
        self.owner
    }

    pub(super) const fn variable(self) -> InferenceTypeId {
        self.variable
    }

    pub(super) const fn kind(self) -> ResultRegionKind {
        self.kind
    }
}

#[derive(Debug)]
pub(super) struct ExpressionTypeRegions {
    block_owners: BTreeMap<BoundBlockId, BoundExpressionId>,
    break_variables: BTreeMap<SyntaxAnchor, InferenceTypeId>,
    results: BTreeMap<SyntaxAnchor, ResultRegion>,
}

impl ExpressionTypeRegions {
    pub(super) fn block_owner(&self, block: BoundBlockId) -> Option<BoundExpressionId> {
        self.block_owners.get(&block).copied()
    }

    pub(super) fn break_variable(&self, target: SyntaxAnchor) -> Option<InferenceTypeId> {
        self.break_variables.get(&target).copied()
    }

    pub(super) fn result(&self, target: SyntaxAnchor) -> Option<ResultRegion> {
        self.results.get(&target).copied()
    }
}

pub(super) fn initialize_expression_type_regions<C>(
    request: CheckerUnitView<'_, C>,
    variables: &NodeVariables<BoundExpressionId>,
    block_variables: &NodeVariables<BoundBlockId>,
    block_owners: BTreeMap<BoundBlockId, BoundExpressionId>,
    inference: &mut TypeInferenceContext,
) -> ExpressionTypeRegions
where
    C: CheckerRequestContext + ?Sized,
{
    let mut results = BTreeMap::new();

    for (block, variable) in block_variables.iter() {
        let Some(bound) = request.view().block(block) else {
            panic!(
                "bound node {:?} must belong to the committed tree and checked inputs",
                AnyBoundNodeId::from(block)
            );
        };

        let Some(owner) = block_owners.get(&block).copied() else {
            continue;
        };

        results.insert(
            bound.origin().source_anchor(),
            ResultRegion {
                owner,
                variable,
                kind: ResultRegionKind::SingleYield,
            },
        );
    }

    for &expression in variables.nodes() {
        let Some(BoundExpression::Structured(bound)) = request.view().expression(expression) else {
            continue;
        };

        let kind = match bound.kind() {
            BoundStructuredExpressionKind::ArrayGenerator => ResultRegionKind::ArrayGenerator,
            BoundStructuredExpressionKind::GeneralGenerator => ResultRegionKind::GeneralGenerator,
            BoundStructuredExpressionKind::PartsConstruction => ResultRegionKind::PartsConstruction,
            _ => continue,
        };

        let Some(variable) = inference.fresh(bound.is_recovered()) else {
            panic!(
                "One unit contains more expression variables than the checker can identify compactly. in initialize_expression_type_regions"
            );
        };

        results.insert(
            bound.origin().source_anchor(),
            ResultRegion { owner: expression, variable, kind },
        );
    }

    let break_variables = collect_break_variables(request, variables);

    ExpressionTypeRegions { block_owners, break_variables, results }
}

fn collect_break_variables<C>(
    request: CheckerUnitView<'_, C>,
    variables: &NodeVariables<BoundExpressionId>,
) -> BTreeMap<SyntaxAnchor, InferenceTypeId>
where
    C: CheckerRequestContext + ?Sized,
{
    let mut regions = BTreeMap::new();

    for (expression, variable) in variables.iter() {
        let Some(bound) = request.view().expression(expression) else {
            panic!(
                "bound node {:?} must belong to the committed tree and checked inputs",
                expression
            );
        };

        let target = match bound {
            BoundExpression::Structured(bound)
                if matches!(
                    bound.kind(),
                    BoundStructuredExpressionKind::Loop | BoundStructuredExpressionKind::While
                ) =>
            {
                Some(bound.origin().source_anchor())
            }
            BoundExpression::For(bound) => Some(bound.origin().source_anchor()),
            BoundExpression::Generator(bound) => Some(bound.region()),
            _ => None,
        };

        if let Some(target) = target {
            regions.insert(target, variable);
        }
    }

    regions
}
