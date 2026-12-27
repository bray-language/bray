use std::sync::Arc;

use bray_bound_tree::{BoundUnitKey, StoragePlan};
use bray_checker::semantic_unit_context;
use bray_diagnostics::{DiagnosticBag, DiagnosticResult};

use super::support::plan_storage;
use crate::compilation::checker::checker_result;
use crate::compilation::state::Compilation;
use crate::fact::{CancellationToken, CompilationFactKey, FactQueryError};

impl Compilation {
    pub(in crate::compilation) fn storage_plan_with_cancellation(
        &self,
        key: BoundUnitKey,
        cancellation: &CancellationToken,
    ) -> Result<Arc<DiagnosticResult<StoragePlan>>, FactQueryError> {
        self.unit_query(
            &self.state.storage_plans,
            CompilationFactKey::StoragePlan(key.clone()),
            key.clone(),
            cancellation,
            |cancellation| {
                let bound = self.bound_unit_with_cancellation(key.clone(), cancellation)?;

                let declared = self.declared_value_type_templates_with_cancellation(key.clone(), cancellation)?;

                let expressions = self.expression_semantics_with_cancellation(key.clone(), cancellation)?;

                let patterns = self.patterns_with_cancellation(key.clone(), cancellation)?;

                let context = self.checker_context_for(&key, cancellation)?;

                let semantic_context = semantic_unit_context(context.symbols(), bound.value());

                let result = plan_storage(
                    bound.value(),
                    &semantic_context,
                    &context,
                    declared.value(),
                    expressions.value(),
                    patterns.value(),
                )?;

                let (plan, plan_diagnostics) = result.into_parts();

                let diagnostics = DiagnosticBag::merged_all([
                    bound.diagnostics(),
                    declared.diagnostics(),
                    expressions.diagnostics(),
                    patterns.diagnostics(),
                    &plan_diagnostics,
                ]);

                Ok(DiagnosticResult::new(plan, diagnostics))
            },
        )
    }

    pub(in crate::compilation) fn storage_cleanup_with_cancellation(
        &self,
        key: BoundUnitKey,
        cancellation: &CancellationToken,
    ) -> Result<Arc<DiagnosticResult<bray_bound_tree::CheckedStorageCleanup>>, FactQueryError> {
        self.unit_query(
            &self.state.storage_cleanup,
            CompilationFactKey::StorageCleanup(key.clone()),
            key.clone(),
            cancellation,
            |cancellation| {
                let bound = self.bound_unit_with_cancellation(key.clone(), cancellation)?;
                let expressions = self.expression_semantics_with_cancellation(key.clone(), cancellation)?;
                let storage = self.storage_plan_with_cancellation(key.clone(), cancellation)?;
                let context = self.checker_context_for(&key, cancellation)?;
                let semantic = semantic_unit_context(context.symbols(), bound.value());
                let request = bray_checker::CheckerUnitView::new(bound.value(), &semantic, &context);

                let result = checker_result(bray_checker::plan_storage_cleanup(
                    request,
                    expressions.value(),
                    storage.value(),
                ))?;

                let (cleanup, diagnostics) = result.into_parts();

                let diagnostics = DiagnosticBag::merged_all([storage.diagnostics(), &diagnostics]);

                Ok(DiagnosticResult::new(cleanup, diagnostics))
            },
        )
    }

    /// Lets go of what only the check of a unit needs, once it is done. A build lowers the unit as part of its check.
    ///
    /// These results take about a quarter of the memory of a check.
    pub(in crate::compilation) fn release_storage_results(&self, key: &BoundUnitKey) {
        self.state.storage_plans.release(key);
        self.state.storage_cleanup.release(key);
        self.state.memory_operations.release(key);
    }

    /// Returns the boolean generators that a body only observes.
    pub(in crate::compilation) fn generator_observations(
        &self,
        key: &BoundUnitKey,
        cancellation: &CancellationToken,
    ) -> Result<bray_bound_tree::GeneratorObservations, FactQueryError> {
        let bound = self.bound_unit_with_cancellation(key.clone(), cancellation)?;
        let expressions = self.expression_semantics_with_cancellation(key.clone(), cancellation)?;
        let context = self.checker_context_for(key, cancellation)?;
        let semantic = semantic_unit_context(context.symbols(), bound.value());
        let request = bray_checker::CheckerUnitView::new(bound.value(), &semantic, &context);

        Ok(bray_checker::generator_observations(request, expressions.value()))
    }
}
