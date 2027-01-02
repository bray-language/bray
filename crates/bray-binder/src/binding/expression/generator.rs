use bray_bound_tree::{
    BoundExpression, BoundExpressionId, BoundGeneratorExpression, BoundIterationSource, BoundStructuredExpression,
    BoundStructuredExpressionKind,
};
use bray_declarations::SyntaxAnchor;
use bray_symbols::{LocalScopeBoundary, LocalScopeId, TypeId};
use bray_syntax::{
    GeneratorIterationExpressionSyntax, SourceSyntaxNode, SyntaxNodeView, SyntaxWalkRoot, syntax_node_view,
};

use super::ExpressionBinder;
use crate::BindingQueryContext;
use crate::binder::{Binder, ControlTarget, ControlTargetKind, PatternBindingMode};
use crate::binding::BindingResult;

impl ExpressionBinder {
    pub(super) fn bind_generator_region<C, S>(
        &mut self,
        binder: &mut Binder<'_, C>,
        scope: LocalScopeId,
        syntax: &S,
        iteration: &GeneratorIterationExpressionSyntax,
        kind: BoundStructuredExpressionKind,
        ty: Option<TypeId>,
    ) -> BindingResult<BoundExpressionId, C::UpstreamError>
    where
        C: BindingQueryContext + ?Sized,
        S: SourceSyntaxNode + SyntaxWalkRoot,
    {
        let region = SyntaxAnchor::from_node(syntax);
        let target = ControlTarget::new(ControlTargetKind::GeneratorRegion, region);

        binder.push_control_target(target);

        let builds_parts = kind == BoundStructuredExpressionKind::PartsConstruction;
        let iteration = self.bind_generator_iteration(binder, scope, iteration, builds_parts);

        if binder.pop_control_target() != Some(target) {
            return Err(crate::binding::BindingError::ControlTargetMismatch);
        }

        self.push_generator_region(binder, syntax_node_view(syntax), iteration?, kind, ty)
    }

    pub(super) fn bind_generator_iteration<C>(
        &mut self,
        binder: &mut Binder<'_, C>,
        scope: LocalScopeId,
        syntax: &GeneratorIterationExpressionSyntax,
        builds_parts: bool,
    ) -> BindingResult<BoundExpressionId, C::UpstreamError>
    where
        C: BindingQueryContext + ?Sized,
    {
        let source = self.bind_iteration_source(binder, scope, &syntax.iteration_source(), builds_parts)?;
        let was_in_parts_loop = self.is_in_parts_loop;

        let pattern_syntax = syntax.irrefutable_pattern();

        let pattern_scope = binder.unit_mut().push_scope(
            scope,
            LocalScopeBoundary::PatternArm,
            SyntaxAnchor::from_node(&pattern_syntax),
        )?;

        let pattern = binder.bind_irrefutable_pattern(
            self.path_context_for(pattern_scope, self.path_context.access()),
            &pattern_syntax,
            self.error_type,
            self.error_type,
            PatternBindingMode::Declaration,
        )?;

        binder.activate_pattern_bindings(pattern_scope, &pattern)?;

        let region = SyntaxAnchor::from_node(syntax);
        let target = ControlTarget::new(ControlTargetKind::GeneratorIteration, region);

        binder.push_control_target(target);

        self.is_in_parts_loop |= source.has_parts;

        let body = binder.bind_non_yielding_block(pattern_scope, &syntax.block_expression(), self);

        self.is_in_parts_loop = was_in_parts_loop;

        if binder.pop_control_target() != Some(target) {
            return Err(crate::binding::BindingError::ControlTargetMismatch);
        }

        let body = body?;
        let pattern = pattern.pattern();

        let is_recovered = syntax.is_recovered()
            || region.is_recovered()
            || binder.children_are_recovered(&[source.expression], &[body])
            || binder.pattern_is_recovered(pattern);

        let expression = BoundGeneratorExpression::new(
            binder.source_origin(syntax),
            BoundIterationSource::new(source.expression, source.mode),
            pattern,
            body,
            region,
            None,
            is_recovered,
        );

        self.push(binder, BoundExpression::Generator(expression))
    }

    fn push_generator_region<C>(
        &self,
        binder: &mut Binder<'_, C>,
        syntax: SyntaxNodeView<'_>,
        iteration: BoundExpressionId,
        kind: BoundStructuredExpressionKind,
        ty: Option<TypeId>,
    ) -> BindingResult<BoundExpressionId, C::UpstreamError>
    where
        C: BindingQueryContext + ?Sized,
    {
        let is_recovered = syntax.is_recovered() || binder.expression_is_recovered(iteration);

        let expression =
            BoundStructuredExpression::new(binder.source_origin(&syntax), kind, [iteration], [], [], ty, is_recovered);

        self.push(binder, BoundExpression::Structured(expression))
    }
}
