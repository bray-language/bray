use std::collections::BTreeSet;
use std::sync::Arc;

use bray_bound_tree::BoundUnitKey;
use bray_diagnostics::DiagnosticResult;

use super::super::{CancellationToken, CompilationFactKey, FactCellMap, FactQueryError, FactRuntime, QueryPriority};

#[cfg(test)]
use super::super::FactCellTestObserver;

#[derive(Debug)]
pub(crate) struct UnitQueryCache<T> {
    cells: FactCellMap<BoundUnitKey, Arc<DiagnosticResult<T>>>,
}

impl<T> UnitQueryCache<T>
where
    T: Send + Sync + 'static,
{
    pub(crate) fn new() -> Self {
        Self { cells: FactCellMap::new() }
    }

    pub(crate) fn updated(
        &self,
        reusable: &BTreeSet<CompilationFactKey>,
        semantic_key: impl Fn(&BoundUnitKey) -> CompilationFactKey,
    ) -> Self {
        Self { cells: self.cells.updated(reusable, semantic_key) }
    }

    #[cfg(test)]
    pub(crate) fn compare(
        &self,
        other: &Self,
        semantic_key: impl Fn(&BoundUnitKey) -> CompilationFactKey,
        different: &mut Vec<String>,
    ) where
        T: std::fmt::Debug + PartialEq,
    {
        self.cells.compare(&other.cells, semantic_key, different);
    }

    #[cfg(test)]
    pub(crate) fn get_or_compute(
        &self,
        runtime: &FactRuntime,
        cancellation: &CancellationToken,
        semantic_key: CompilationFactKey,
        unit_key: BoundUnitKey,
        compute: impl FnOnce() -> Result<DiagnosticResult<T>, FactQueryError> + Send,
    ) -> Result<Arc<DiagnosticResult<T>>, FactQueryError> {
        let priority = runtime.current_priority()?.unwrap_or(QueryPriority::Normal);

        self.get_or_compute_with_priority(runtime, cancellation, priority, semantic_key, unit_key, |_| compute())
    }

    pub(crate) fn get_or_compute_with_priority(
        &self,
        runtime: &FactRuntime,
        cancellation: &CancellationToken,
        priority: QueryPriority,
        semantic_key: CompilationFactKey,
        unit_key: BoundUnitKey,
        compute: impl FnOnce(&CancellationToken) -> Result<DiagnosticResult<T>, FactQueryError> + Send,
    ) -> Result<Arc<DiagnosticResult<T>>, FactQueryError> {
        if semantic_key.bound_unit_key() != Some(&unit_key) {
            panic!(
                "query runtime InvalidUnitQueryKey contract failed: fact={:?}, unit={:?}",
                semantic_key, unit_key
            );
        }

        let profile = runtime
            .profile()
            .map(|profile| (profile, crate::profile::profile_query_kind(&semantic_key)));

        // The map owns the immutable unit identity independently of the caller's request.
        let cell = self.cells.cell(unit_key.clone());

        let published = cell.get_or_compute_requested_with_priority(
            runtime,
            semantic_key,
            cancellation,
            priority,
            |shared_cancellation| {
                let result = compute(shared_cancellation)?;

                crate::profile::record_query_diagnostic_collection(profile, result.diagnostics().len());

                Ok(Arc::new(result))
            },
        )?;

        crate::profile::record_query_result_reference::<DiagnosticResult<T>>(profile);

        // Publication must outlive the short-lived map and cell borrows returned by this query.
        Ok(Arc::clone(published))
    }

    /// Lets go of the result for a key. A later request computes the same result again.
    pub(crate) fn release(&self, key: &BoundUnitKey) {
        self.cells.release(key);
    }

    /// Returns whether the result for a key is available without computing it. It can become available at any time, so
    /// no result may depend on the answer.
    pub(crate) fn is_published(&self, key: &BoundUnitKey) -> Result<bool, FactQueryError> {
        self.cells.is_published(key)
    }

    #[cfg(test)]
    pub(crate) fn shares_cell_with(&self, other: &Self, key: &BoundUnitKey) -> bool {
        self.cells.shares_cell_with(&other.cells, key)
    }

    #[cfg(test)]
    pub(crate) fn set_test_observer(
        &self,
        key: &BoundUnitKey,
        observer: FactCellTestObserver,
    ) -> Result<(), FactQueryError> {
        // Test observers attach to the same exact cell used by production publication.
        self.cells.cell(key.clone()).set_test_observer(observer)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use bray_diagnostics::DiagnosticResult;

    use super::UnitQueryCache;
    use crate::fact::{CancellationToken, CompilationFactKey, FactQueryError, FactRuntime};
    use crate::test_support::callable_body_key;

    #[test]
    fn repeated_requests_publish_one_atomic_result() {
        let runtime = FactRuntime::default();
        let cancellation = CancellationToken::new();
        let cache = UnitQueryCache::new();
        let computations = AtomicUsize::new(0);

        let key = callable_body_key(0);

        let first = published(&cache, &runtime, &cancellation, key.clone(), || {
            computations.fetch_add(1, Ordering::SeqCst);

            computation(11)
        });

        let second = published(&cache, &runtime, &cancellation, key, || {
            computations.fetch_add(1, Ordering::SeqCst);

            computation(22)
        });

        assert!(std::sync::Arc::ptr_eq(&first, &second));
        assert_eq!(first.value(), &11);
        assert_eq!(computations.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn cancellation_publishes_no_partial_result() {
        let runtime = FactRuntime::default();
        let cancelled = CancellationToken::new();
        let cache = UnitQueryCache::new();

        let key = callable_body_key(1);

        cancelled.cancel();

        let result = cache.get_or_compute(
            &runtime,
            &cancelled,
            CompilationFactKey::BoundUnit(key.clone()),
            key.clone(),
            || computation(3),
        );

        assert!(matches!(result, Err(FactQueryError::Cancelled)));
        assert_eq!(cache.is_published(&key), Ok(false));

        let retried = cache.get_or_compute(
            &runtime,
            &CancellationToken::new(),
            CompilationFactKey::BoundUnit(key.clone()),
            key,
            || computation(4),
        );

        assert!(retried.is_ok());
    }

    #[test]
    fn unit_queries_retain_both_mismatched_identities() {
        let runtime = FactRuntime::default();
        let cancellation = CancellationToken::new();
        let cache = UnitQueryCache::new();
        let unit = callable_body_key(2);

        let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            cache.get_or_compute(&runtime, &cancellation, CompilationFactKey::SyntaxTree, unit.clone(), || {
                computation(5)
            })
        }))
        .expect_err("compiler invariant must panic");

        let message = bray_testing::panic_payload_text(panic.as_ref());

        assert!(message.contains("InvalidUnitQueryKey"));
        assert!(message.contains("SyntaxTree"));
    }

    fn published(
        cache: &UnitQueryCache<u32>,
        runtime: &FactRuntime,
        cancellation: &CancellationToken,
        key: bray_bound_tree::BoundUnitKey,
        compute: impl FnOnce() -> Result<DiagnosticResult<u32>, FactQueryError> + Send,
    ) -> std::sync::Arc<DiagnosticResult<u32>> {
        match cache.get_or_compute(runtime, cancellation, CompilationFactKey::BoundUnit(key.clone()), key, compute) {
            Ok(value) => value,
            Err(error) => panic!("unit query result must publish: {error:?}"),
        }
    }

    fn computation(value: u32) -> Result<DiagnosticResult<u32>, FactQueryError> {
        Ok(DiagnosticResult::without_diagnostics(value))
    }
}
