use std::collections::BTreeMap;

use bray_bound_tree::{
    AnyBoundNodeId, BoundBlockId, BoundExpressionId, BoundPatternId, BoundReferenceTarget, BoundUnit, BoundUnitKey,
    BoundUnitRoot, BoundUnitView,
};
use bray_declarations::SyntaxAnchor;
use bray_diagnostics::{Diagnostic, DiagnosticBag, DiagnosticResult};
use bray_symbols::{LocalBindingSymbolId, LocalScopeBoundary, LocalScopeId, SymbolName, TypeData, TypeId};

use crate::BindingQueryContext;
use crate::unit::{
    BoundUnitConstructionError, BoundUnitConstructionResult, BoundUnitLocalBuilder, BoundUnitLocalCheckpoint,
};

/// The operation performed by one pattern binder.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum PatternBindingMode {
    Declaration,
    Scoped,
    Assignment,
    MatchObserve,
    MatchConsume,
}

/// The category of one active source-level control target.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ControlTargetKind {
    Callable,
    Loop,
    GeneratorIteration,
    GeneratorRegion,
    Block,
}

/// One exact target available to return, break, or continue binding.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct ControlTarget {
    kind: ControlTargetKind,
    syntax: SyntaxAnchor,
}

impl ControlTarget {
    pub(crate) const fn new(kind: ControlTargetKind, syntax: SyntaxAnchor) -> Self {
        Self { kind, syntax }
    }

    pub(crate) const fn kind(self) -> ControlTargetKind {
        self.kind
    }

    pub(crate) const fn syntax(self) -> SyntaxAnchor {
        self.syntax
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct BinderCheckpoint {
    unit: BoundUnitLocalCheckpoint,
    diagnostics: usize,
    control_targets: Box<[ControlTarget]>,
    known_value_type_log: usize,
    contextual_pattern_bindings: usize,
    nested_units: usize,
}

/// Mutable state owned exclusively by one binding operation.
#[derive(Debug)]
pub(crate) struct Binder<'binding_context, C: BindingQueryContext + ?Sized> {
    binding_context: &'binding_context C,
    unit: BoundUnitLocalBuilder,
    diagnostics: Vec<Diagnostic>,
    control_targets: Vec<ControlTarget>,
    known_value_types: BTreeMap<BoundReferenceTarget, TypeId>,
    known_value_type_log: Vec<(BoundReferenceTarget, Option<TypeId>)>,
    contextual_pattern_bindings: Vec<(LocalScopeId, SymbolName, LocalBindingSymbolId, BoundPatternId)>,
    nested_units: Vec<BoundUnitKey>,
}

impl<'binding_context, C: BindingQueryContext + ?Sized> Binder<'binding_context, C> {
    pub(crate) fn new(binding_context: &'binding_context C, unit: BoundUnitLocalBuilder) -> Self {
        Self {
            binding_context,
            unit,
            diagnostics: Vec::new(),
            control_targets: Vec::new(),
            known_value_types: BTreeMap::new(),
            known_value_type_log: Vec::new(),
            contextual_pattern_bindings: Vec::new(),
            nested_units: Vec::new(),
        }
    }

    pub(crate) const fn binding_context(&self) -> &'binding_context C {
        self.binding_context
    }

    pub(crate) const fn unit_mut(&mut self) -> &mut BoundUnitLocalBuilder {
        &mut self.unit
    }

    pub(crate) const fn unit(&self) -> &BoundUnitLocalBuilder {
        &self.unit
    }

    pub(crate) fn unit_view(&self) -> BoundUnitView<'_> {
        self.unit.view()
    }

    pub(crate) fn expression_is_recovered(&self, expression: BoundExpressionId) -> bool {
        self.node_is_recovered(expression.into())
    }

    pub(crate) fn pattern_is_recovered(&self, pattern: BoundPatternId) -> bool {
        self.node_is_recovered(pattern.into())
    }

    pub(crate) fn block_is_recovered(&self, block: BoundBlockId) -> bool {
        self.node_is_recovered(block.into())
    }

    pub(crate) fn children_are_recovered(&self, operands: &[BoundExpressionId], blocks: &[BoundBlockId]) -> bool {
        operands.iter().any(|operand| self.expression_is_recovered(*operand))
            || blocks.iter().any(|block| self.block_is_recovered(*block))
    }

    fn node_is_recovered(&self, node: AnyBoundNodeId) -> bool {
        self.unit_view().node_is_recovered(node).is_none_or(|is_recovered| is_recovered)
    }

    pub(crate) fn push_control_target(&mut self, target: ControlTarget) {
        self.control_targets.push(target);
    }

    pub(crate) fn pop_control_target(&mut self) -> Option<ControlTarget> {
        self.control_targets.pop()
    }

    #[cfg(test)]
    pub(crate) fn control_target(&self) -> Option<ControlTarget> {
        self.control_targets.last().copied()
    }

    pub(crate) fn control_target_of_kind(&self, kind: ControlTargetKind) -> Option<ControlTarget> {
        self.control_target_of_kinds(&[kind])
    }

    pub(crate) fn control_target_of_kinds(&self, kinds: &[ControlTargetKind]) -> Option<ControlTarget> {
        self.control_targets
            .iter()
            .rev()
            .copied()
            .find(|target| kinds.contains(&target.kind()))
    }

    pub(crate) fn record_value_type(&mut self, target: BoundReferenceTarget, ty: TypeId) {
        let data = self.binding_context.semantic_values().type_data(ty);

        if matches!(data, TypeData::Error) {
            return;
        }

        let previous = self.known_value_types.insert(target, ty);

        if previous != Some(ty) {
            self.known_value_type_log.push((target, previous));
        }
    }

    pub(crate) fn value_type(&self, target: BoundReferenceTarget) -> Option<TypeId> {
        self.known_value_types.get(&target).copied()
    }

    pub(crate) fn record_contextual_pattern_binding(
        &mut self,
        scope: LocalScopeId,
        name: SymbolName,
        binding: LocalBindingSymbolId,
        pattern: BoundPatternId,
    ) {
        self.contextual_pattern_bindings.push((scope, name, binding, pattern));
    }

    pub(crate) fn contextual_pattern_binding(
        &self,
        mut scope: LocalScopeId,
        name: &str,
    ) -> Result<Option<(LocalBindingSymbolId, BoundPatternId)>, BoundUnitConstructionError> {
        loop {
            if !self.unit.local_symbols_named(scope, name).is_empty()
                || !self.unit.surface_symbols_named(scope, name).is_empty()
            {
                return Ok(None);
            }

            if let Some((_, _, binding, pattern)) =
                self.contextual_pattern_bindings
                    .iter()
                    .rev()
                    .find(|(candidate_scope, candidate_name, _, _)| {
                        *candidate_scope == scope && candidate_name.as_str() == name
                    })
            {
                return Ok(Some((*binding, *pattern)));
            }

            if self.unit.scope_boundary(scope) == LocalScopeBoundary::Callable {
                return Ok(None);
            }

            let Some(parent) = self.unit.scope_parent(scope) else {
                return Ok(None);
            };

            scope = parent;
        }
    }

    pub(crate) fn add_diagnostic(&mut self, diagnostic: Diagnostic) {
        self.diagnostics.push(diagnostic);
    }

    pub(crate) fn add_nested_unit(&mut self, unit: BoundUnitKey) {
        self.nested_units.push(unit);
    }

    pub(crate) fn checkpoint(&self) -> BinderCheckpoint {
        BinderCheckpoint {
            unit: self.unit.checkpoint(),
            diagnostics: self.diagnostics.len(),
            control_targets: self.control_targets.clone().into_boxed_slice(),
            known_value_type_log: self.known_value_type_log.len(),
            contextual_pattern_bindings: self.contextual_pattern_bindings.len(),
            nested_units: self.nested_units.len(),
        }
    }

    pub(crate) fn rollback(&mut self, checkpoint: BinderCheckpoint) -> bool {
        if checkpoint.diagnostics > self.diagnostics.len()
            || checkpoint.known_value_type_log > self.known_value_type_log.len()
            || checkpoint.contextual_pattern_bindings > self.contextual_pattern_bindings.len()
            || checkpoint.nested_units > self.nested_units.len()
        {
            return false;
        }

        if !self.unit.rollback(checkpoint.unit) {
            return false;
        }

        self.diagnostics.truncate(checkpoint.diagnostics);
        self.control_targets = checkpoint.control_targets.into_vec();

        for (target, previous) in self.known_value_type_log.drain(checkpoint.known_value_type_log..).rev() {
            match previous {
                Some(ty) => {
                    self.known_value_types.insert(target, ty);
                }
                None => {
                    self.known_value_types.remove(&target);
                }
            }
        }

        self.contextual_pattern_bindings
            .truncate(checkpoint.contextual_pattern_bindings);

        self.nested_units.truncate(checkpoint.nested_units);

        true
    }

    pub(crate) fn transaction_context_is_balanced(&self, checkpoint: &BinderCheckpoint) -> bool {
        *checkpoint.control_targets == self.control_targets
    }

    pub(crate) fn finish(mut self) -> BinderOutput {
        let unit = self.unit.finish();
        let diagnostics = DiagnosticBag::from(self.diagnostics);

        // An expression can be bound more than once.
        self.nested_units.sort_unstable();
        self.nested_units.dedup();

        BinderOutput { unit, diagnostics, nested_units: self.nested_units }
    }
}

/// Completed binding state used to create a bound unit.
#[derive(Debug)]
pub(crate) struct BinderOutput {
    unit: BoundUnitConstructionResult,
    diagnostics: DiagnosticBag,
    nested_units: Vec<BoundUnitKey>,
}

impl BinderOutput {
    #[cfg(test)]
    pub(crate) const fn unit(&self) -> &BoundUnitConstructionResult {
        &self.unit
    }

    #[cfg(test)]
    pub(crate) const fn diagnostics(&self) -> &DiagnosticBag {
        &self.diagnostics
    }

    #[cfg(test)]
    pub(crate) fn nested_units(&self) -> &[BoundUnitKey] {
        &self.nested_units
    }

    pub(crate) fn into_diagnostics(self) -> DiagnosticBag {
        self.diagnostics
    }

    pub(crate) fn into_bound_unit(self, root: BoundUnitRoot) -> DiagnosticResult<BoundUnit> {
        let (key, tree, local_symbols, _) = self.unit.into_parts();

        let unit = BoundUnit::new(key, tree, local_symbols, self.nested_units, root);

        DiagnosticResult::new(unit, self.diagnostics)
    }
}

#[cfg(test)]
mod tests {
    use bray_bound_tree::BoundReferenceTarget;
    use bray_diagnostics::{Diagnostic, DiagnosticKind, SeverityKind};
    use bray_symbols::{AnyLocalSymbolId, LocalSymbolRegionId, SemanticValueStore, TypeData};

    use super::{Binder, ControlTarget, ControlTargetKind};
    use crate::BindingQueryContext;
    use crate::query::test_support::{TestContext, TestFixture as QueryFixture};
    use crate::unit::test_support::{builder, fixture, push_binding};

    #[test]
    fn binders_expose_typed_inputs_and_control_targets() {
        let query_fixture = QueryFixture::new();
        let binding_context = query_fixture.context();

        let unit_fixture = fixture();
        let unit = builder(&unit_fixture, LocalSymbolRegionId::new(20));

        let mut binder = Binder::new(&binding_context, unit);

        let target = ControlTarget::new(ControlTargetKind::Callable, unit_fixture.first);

        binder.push_control_target(target);

        assert_eq!(
            binder.binding_context().semantic_values().id(),
            query_fixture.semantic_values.id()
        );

        assert_eq!(binder.control_target(), Some(target));
        assert_eq!(target.kind(), ControlTargetKind::Callable);
        assert_eq!(target.syntax(), unit_fixture.first);

        assert_eq!(binder.pop_control_target(), Some(target));
    }

    #[test]
    fn rollback_discards_candidate_state_and_reuses_deterministic_slots() {
        let query_fixture = QueryFixture::new();
        let binding_context = query_fixture.context();

        let unit_fixture = fixture();
        let unit = builder(&unit_fixture, LocalSymbolRegionId::new(21));

        let mut binder = Binder::new(&binding_context, unit);

        let root = binder.unit_mut().root_scope();
        let checkpoint = binder.checkpoint();

        let abandoned = push_binding(binder.unit_mut(), root, unit_fixture.first, false);

        binder.unit_mut().activate_local(root, abandoned);

        let Ok(known_type) = binding_context.semantic_values().intern_type(TypeData::tuple([])) else {
            panic!("known test type must be available");
        };

        let abandoned_target = BoundReferenceTarget::Local(abandoned.into());

        binder.record_value_type(abandoned_target, known_type);

        assert_eq!(binder.value_type(abandoned_target), Some(known_type));

        binder.push_control_target(ControlTarget::new(ControlTargetKind::Loop, unit_fixture.first));

        binder.add_diagnostic(diagnostic());

        let nested = binder.unit().key().block_constant(unit_fixture.first);

        binder.add_nested_unit(nested);

        assert!(binder.rollback(checkpoint));

        assert_eq!(binder.control_target(), None);
        assert_eq!(binder.value_type(abandoned_target), None);

        let reused = push_binding(binder.unit_mut(), root, unit_fixture.first, false);

        assert_eq!(reused, abandoned);
        binder.unit_mut().activate_local(root, reused);

        let result = binder.finish();

        assert!(result.diagnostics().is_empty());
        assert!(result.nested_units().is_empty());

        let Some(scope) = result.unit().local_symbols().scope(root) else {
            panic!("root scope must be published");
        };

        assert_eq!(scope.local_symbols_named("value"), &[AnyLocalSymbolId::from(reused)]);
    }

    #[test]
    fn recording_value_types_preserves_foreign_store_identity() {
        let query_fixture = QueryFixture::new();
        let binding_context = query_fixture.context();
        let unit_fixture = fixture();
        let unit = builder(&unit_fixture, LocalSymbolRegionId::new(22));
        let mut binder = Binder::new(&binding_context, unit);

        let foreign =
            SemanticValueStore::try_new().unwrap_or_else(|error| panic!("foreign store must initialize: {error:?}"));

        let foreign_type = foreign
            .intern_type(TypeData::Error)
            .unwrap_or_else(|error| panic!("foreign type must intern: {error:?}"));

        assert!(
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                binder.record_value_type(BoundReferenceTarget::Surface(query_fixture.constant.into()), foreign_type);
            }))
            .is_err()
        );
    }

    #[test]
    fn nested_units_are_deduplicated_sorted_and_rolled_back_with_failed_work() {
        let query_fixture = QueryFixture::new();
        let binding_context = query_fixture.context();

        let unit_fixture = fixture();
        let unit = builder(&unit_fixture, LocalSymbolRegionId::new(22));

        let mut binder = Binder::new(&binding_context, unit);

        let first = binder.unit().key().block_constant(unit_fixture.first);
        let second = binder.unit().key().block_constant(unit_fixture.second);
        let abandoned = binder.unit().key().block_constant(unit_fixture.foreign);
        let mut expected = [first.clone(), second.clone()];

        expected.sort_unstable();

        binder.add_nested_unit(second.clone());
        binder.add_nested_unit(first);
        binder.add_nested_unit(second);

        let checkpoint = binder.checkpoint();

        binder.add_diagnostic(diagnostic());
        binder.add_nested_unit(abandoned);

        assert!(binder.rollback(checkpoint));

        let result = binder.finish();

        assert_eq!(result.nested_units(), expected);
        assert!(result.diagnostics().is_empty());
    }

    #[test]
    fn binders_are_task_local_and_outputs_are_shareable() {
        fn assert_send<T: Send>() {}
        fn assert_send_sync<T: Send + Sync>() {}

        type TestBinder = Binder<'static, TestContext<'static>>;

        assert_send::<TestBinder>();
        assert_send_sync::<super::BinderOutput>();
    }

    fn diagnostic() -> Diagnostic {
        Diagnostic::new(DiagnosticKind::DeclarationDuplicateName, SeverityKind::Error)
    }
}
