use std::collections::BTreeSet;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use bray_declarations::PieceReader;
use bray_source::SourceId;

use crate::WorkerBudget;
use crate::profile::{
    CompilationProfileConfiguration, CompilationProfileContext, CompilationProfileReport, ProfileSession,
    profile_query_kind,
};
#[cfg(test)]
use std::fmt;

use super::super::records::{FactRecord, FactRecords};
use super::super::scheduler::FactScheduler;
use super::super::task::{
    FactTaskContext, FactTaskIdentity, RecordedDependencies, RuntimeIdentity, active_facts, capture_evaluations,
    current_context, record_completed_request, record_frozen_fact, record_input, record_read, request_cycle,
};
use super::super::{
    CapacityResource, ChangedTables, CompilationFactKey, CompilationInputKey, CompilationInputs, FactCell, FactNumber,
    FactQueryError, FactRuntimeFailure, QueryPriority, QueryPriorityDemand, Read, SourceEdit, SynchronizationComponent,
};

/// The facts of a snapshot after an update.
#[derive(Debug)]
pub(crate) struct Survivors {
    /// The facts whose results the updated snapshot takes over.
    pub(crate) retained: BTreeSet<CompilationFactKey>,
    invalidated: BTreeSet<CompilationFactKey>,
}

#[derive(Debug)]
pub(crate) struct FactRuntime {
    next_task: AtomicU64,
    /// What the facts depend on, unless no update will ask for it.
    records: Option<Mutex<FactRecords>>,
    /// The threads that wait for an evaluation on another thread.
    waits: Mutex<Vec<Wait>>,
    inputs: CompilationInputs,
    scheduler: FactScheduler,
    profile: Option<Arc<ProfileSession>>,
    #[cfg(test)]
    observer: Mutex<Option<FactEvaluationTestObserver>>,
}

#[cfg(test)]
#[derive(Clone)]
pub(crate) struct FactEvaluationTestObserver(Arc<dyn Fn(&CompilationFactKey) + Send + Sync>);

#[cfg(test)]
impl FactEvaluationTestObserver {
    pub(crate) fn new(observe: impl Fn(&CompilationFactKey) + Send + Sync + 'static) -> Self {
        Self(Arc::new(observe))
    }

    fn observe(&self, key: &CompilationFactKey) {
        self.0(key);
    }
}

#[cfg(test)]
impl fmt::Debug for FactEvaluationTestObserver {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("FactEvaluationTestObserver")
    }
}

/// A thread that waits until another thread ends an evaluation.
#[derive(Debug)]
struct Wait {
    /// What the thread evaluates. All of it waits, because it needs what the innermost evaluation returns.
    requesters: Arc<[FactTaskContext]>,
    owner: FactTaskIdentity,
}

impl FactRuntime {
    #[cfg(test)]
    pub(crate) fn new(worker_budget: WorkerBudget) -> Self {
        Self::with_profile(worker_budget, None)
    }

    pub(crate) fn with_profile(
        worker_budget: WorkerBudget,
        profile: Option<(CompilationProfileConfiguration, CompilationProfileContext)>,
    ) -> Self {
        let profile =
            profile.map(|(configuration, context)| ProfileSession::new(configuration, worker_budget.get(), context));

        Self {
            next_task: AtomicU64::new(0),
            records: Some(Mutex::default()),
            waits: Mutex::default(),
            inputs: CompilationInputs::default(),
            scheduler: FactScheduler::with_profile(worker_budget, profile.as_ref().map(Arc::clone)),
            profile,
            #[cfg(test)]
            observer: Mutex::new(None),
        }
    }

    pub(crate) fn updated(
        &self,
        worker_budget: WorkerBudget,
        inputs: CompilationInputs,
        profile: Option<Arc<ProfileSession>>,
        edits: &[SourceEdit],
    ) -> (Self, Survivors) {
        let (records, invalidated) = self
            .records(None)
            .expect("a runtime that an update reuses has records")
            .retained(&self.inputs, &inputs, edits);

        let survivors = Survivors {
            retained: records.keys().cloned().collect(),
            invalidated,
        };

        let runtime = Self {
            next_task: AtomicU64::new(0),
            records: Some(Mutex::new(records)),
            waits: Mutex::default(),
            inputs,
            scheduler: FactScheduler::with_profile(worker_budget, profile.as_ref().map(Arc::clone)),
            profile,
            #[cfg(test)]
            observer: Mutex::new(None),
        };

        (runtime, survivors)
    }

    /// Drops the survivors that have read a changed piece, or all with a read if the numbers of the pieces mean nothing
    /// any more. Facts that the snapshot has computed itself stay.
    pub(crate) fn drop_readers(&mut self, survivors: &mut Survivors, changed: ChangedTables<'_>) {
        let records = self.records.as_mut().expect("the runtime of an update has records");

        let records = records
            .get_mut()
            .unwrap_or_else(|_| panic!("no thread panics while it holds the records of a new snapshot"));

        for key in records.drop_readers(changed, |key| survivors.retained.contains(key)) {
            survivors.retained.remove(&key);
            survivors.invalidated.insert(key);
        }
    }

    pub(crate) fn record_survivors(&self, survivors: &Survivors) {
        record_snapshot_profile(self.profile(), &survivors.retained, &survivors.invalidated);
    }

    /// Stops recording what facts depend on. An update can't reuse their values then.
    pub(crate) fn stop_recording(&mut self) {
        self.records = None;
    }

    /// Returns whether the next snapshot can reuse results. Without records it can't. It also starts without results to
    /// free what a long chain of snapshots left behind.
    pub(crate) fn has_reusable_results(&self) -> bool {
        self.records(None).is_some_and(|records| !records.are_worn_out())
    }

    /// Returns a cell that holds `value` for a fact that an update has already recorded.
    pub(crate) fn recorded_cell<T>(&self, key: CompilationFactKey, value: T) -> FactCell<T> {
        let fact = self
            .records(None)
            .and_then(|records| records.number(&key))
            .unwrap_or_else(|| panic!("the update has not recorded {key:?}"));

        FactCell::filled(Arc::new(key), fact, value)
    }

    pub(crate) fn set_inputs(&mut self, inputs: CompilationInputs) {
        self.inputs = inputs;
    }

    pub(crate) fn input_snapshot(&self) -> CompilationInputs {
        self.inputs.clone()
    }

    pub(crate) fn record_input(&self, key: CompilationInputKey) -> Result<(), FactQueryError> {
        if self.records.is_none() {
            return Ok(());
        }

        let is_known = key.fixed_bit().is_some() || self.inputs.get(&key).is_some();

        record_input(self.identity(), &key, is_known)
    }

    pub(crate) fn record_frozen_fact(&self, key: &CompilationFactKey) -> Result<(), FactQueryError> {
        let Some(bit) = key.frozen_bit() else {
            panic!("query runtime InvalidFrozenFact contract failed: fact={:?}", key);
        };

        if self.records.is_none() {
            return Ok(());
        }

        record_frozen_fact(self.identity(), bit)
    }

    #[inline(always)]
    pub(crate) fn profile(&self) -> Option<&ProfileSession> {
        self.profile.as_deref()
    }

    pub(crate) fn profile_session(&self) -> Option<Arc<ProfileSession>> {
        self.profile.as_ref().map(Arc::clone)
    }

    pub(crate) fn profile_configuration(&self) -> Option<CompilationProfileConfiguration> {
        self.profile.as_ref().map(|profile| profile.configuration())
    }

    pub(crate) fn profile_report(&self) -> Option<CompilationProfileReport> {
        self.profile.as_ref().map(|profile| profile.report())
    }

    pub(crate) fn run<T>(
        &self,
        priority: QueryPriority,
        operation: impl FnOnce() -> Result<T, FactQueryError>,
    ) -> Result<T, FactQueryError> {
        self.scheduler.run(priority, operation)?
    }

    pub(crate) fn run_demand<T>(
        &self,
        priority: &QueryPriorityDemand,
        operation: impl FnOnce() -> Result<T, FactQueryError>,
    ) -> Result<T, FactQueryError> {
        self.scheduler.run_demand(priority, operation)?
    }

    /// Releases the current slot while `wait` blocks on a fact that another task computes.
    pub(crate) fn wait_without_slot<T>(&self, wait: impl FnOnce() -> T) -> Result<T, FactQueryError> {
        self.scheduler.wait_without_slot(wait)
    }

    pub(crate) fn current_priority(&self) -> Result<Option<QueryPriority>, FactQueryError> {
        self.scheduler.current_priority()
    }

    pub(crate) fn promote_priority(&self, priority: &QueryPriorityDemand, requested: QueryPriority) {
        self.scheduler.promote(priority, requested);
    }

    pub(crate) fn map_indexed<T>(
        &self,
        len: usize,
        operation: impl Fn(usize) -> T + Send + Sync,
    ) -> Result<Vec<T>, FactQueryError>
    where
        T: Send,
    {
        let priority = self.current_priority()?.unwrap_or(QueryPriority::Normal);

        self.scheduler.map_indexed(priority, len, operation)
    }

    /// Fails if the current task already evaluates the fact that `cycle_key` asks for.
    ///
    /// The requester depends on that fact, because it can recover from the failure. An edit that ends the cycle then
    /// invalidates both.
    pub(crate) fn check_request_cycle(&self, cycle_key: &CompilationFactKey) -> Result<(), FactQueryError> {
        let Some((cycle, fact)) = request_cycle(self.identity(), cycle_key)? else {
            return Ok(());
        };

        record_completed_request(self.identity(), || {
            self.records(Some(&fact)).map(|mut records| records.reserve(&fact))
        })?;

        Err(FactQueryError::Cycle(cycle))
    }

    /// Records a request for a published fact. The readers of a table depend on the pieces that they read instead.
    pub(crate) fn record_completed_request(
        &self,
        key: &CompilationFactKey,
        fact: Option<FactNumber>,
    ) -> Result<(), FactQueryError> {
        record_completed_request(self.identity(), || fact.filter(|_| !key.is_table()))
    }

    /// Returns what learns the pieces that are read from a table, or nothing without records.
    pub(crate) fn piece_reader(&self, reader: PieceReader) -> PieceReader {
        self.records.as_ref().map_or_else(PieceReader::default, |_| reader)
    }

    /// Records that the current evaluation reads the surface from one region to another, or one body.
    pub(crate) fn record_syntax(&self, source: SourceId, first: u32, last: u32) {
        if self.records.is_some() {
            record_read(Read::syntax(source, first, last));
        }
    }

    /// Records a request for `key` whose answer came with the value of another published fact.
    pub(crate) fn record_answered_request(&self, key: &CompilationFactKey) -> Result<(), FactQueryError> {
        record_completed_request(self.identity(), || {
            let number = self.records(Some(key))?.number(key);

            Some(number.unwrap_or_else(|| panic!("completed dependency {key:?} has no record")))
        })
    }

    pub(crate) fn current_task_context(&self) -> Result<Option<FactTaskContext>, FactQueryError> {
        current_context(self.identity())
    }

    pub(crate) fn task_with_cycle_key(
        &self,
        key: Arc<CompilationFactKey>,
        cycle_key: Option<CompilationFactKey>,
    ) -> Result<FactTaskContext, FactQueryError> {
        let identity = self
            .next_task
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |current| current.checked_add(1))
            .map(FactTaskIdentity)
            .map_err(|_| FactRuntimeFailure::CapacityExhausted {
                resource: CapacityResource::TaskIdentity,
                fact: Some(key.as_ref().clone()),
                task: None,
            })?;

        Ok(FactTaskContext::with_cycle_key(self.identity(), identity, key, cycle_key))
    }

    #[cfg(test)]
    pub(crate) fn set_test_observer(&self, observer: FactEvaluationTestObserver) -> Result<(), FactQueryError> {
        let mut current = self.observer.lock().unwrap_or_else(|_| {
            panic!(
                "query runtime SynchronizationPoisoned contract failed: component={:?}",
                SynchronizationComponent::RuntimeDependencies
            )
        });

        *current = Some(observer);

        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn observe(&self, key: &CompilationFactKey) {
        let observer = self
            .observer
            .lock()
            .unwrap_or_else(|_| {
                panic!(
                    "query runtime SynchronizationPoisoned contract failed: component={:?}, fact={:?}",
                    SynchronizationComponent::RuntimeDependencies,
                    Some(key)
                )
            })
            .clone();

        if let Some(observer) = observer {
            observer.observe(key);
        }
    }

    /// Returns what `select` picks from the facts that the current task is evaluating, outermost first.
    pub(crate) fn active_facts<T>(
        &self,
        select: impl FnMut(&CompilationFactKey) -> Option<T>,
    ) -> Result<Vec<T>, FactQueryError> {
        active_facts(self.identity(), select)
    }

    /// Registers that the current thread waits for the evaluation of `owner`, or returns none if `owner` waits for the
    /// current thread. It can't end then while the thread waits.
    pub(crate) fn wait_for(&self, owner: FactTaskIdentity) -> Result<Option<WaitGuard<'_>>, FactQueryError> {
        let requesters = capture_evaluations()?;
        let mut waits = self.waits();

        if waits_for_any(&waits, owner, &requesters) {
            return Ok(None);
        }

        // The guard finds the wait by the same evaluations.
        waits.push(Wait { requesters: Arc::clone(&requesters), owner });

        Ok(Some(WaitGuard { runtime: self, requesters, owner }))
    }

    fn waits(&self) -> MutexGuard<'_, Vec<Wait>> {
        self.waits.lock().unwrap_or_else(|_| {
            panic!(
                "query runtime SynchronizationPoisoned contract failed: component={:?}",
                SynchronizationComponent::RuntimeWaits
            )
        })
    }

    /// Locks the records to look for `fact` or to change its record. Returns none when the runtime keeps no records.
    fn records(&self, fact: Option<&CompilationFactKey>) -> Option<MutexGuard<'_, FactRecords>> {
        let records = self.records.as_ref()?;

        Some(records.lock().unwrap_or_else(|_| {
            panic!(
                "query runtime SynchronizationPoisoned contract failed: component={:?}, fact={fact:?}",
                SynchronizationComponent::RuntimeDependencies
            )
        }))
    }

    fn identity(&self) -> RuntimeIdentity {
        RuntimeIdentity(std::ptr::from_ref(self).addr())
    }

    /// Records what the value of `key` depends on. Returns the number of the fact, or none when the runtime keeps no
    /// records.
    pub(crate) fn record(
        &self,
        key: Arc<CompilationFactKey>,
        dependencies: RecordedDependencies,
    ) -> Option<FactNumber> {
        let mut records = self.records(Some(&key))?;

        Some(records.insert(FactRecord::published(key, dependencies)))
    }

    #[cfg(test)]
    pub(crate) fn dependencies(
        &self,
        key: &CompilationFactKey,
    ) -> Result<Option<Box<[CompilationFactKey]>>, FactQueryError> {
        Ok(self.records(Some(key)).and_then(|records| records.dependencies(key)))
    }

    #[cfg(test)]
    pub(crate) fn input_dependencies(
        &self,
        key: &CompilationFactKey,
    ) -> Result<Option<Box<[CompilationInputKey]>>, FactQueryError> {
        Ok(self.records(Some(key)).and_then(|records| records.input_dependencies(key)))
    }
}

fn record_snapshot_profile(
    profile: Option<&ProfileSession>,
    reusable: &BTreeSet<CompilationFactKey>,
    invalidated: &BTreeSet<CompilationFactKey>,
) {
    let Some(profile) = profile else {
        return;
    };

    for fact in reusable {
        profile.record_cross_snapshot_reuse(profile_query_kind(fact));
    }

    for fact in invalidated {
        profile.record_invalidation(profile_query_kind(fact));
    }
}

#[cfg(test)]
impl Default for FactRuntime {
    fn default() -> Self {
        Self::new(WorkerBudget::serial())
    }
}

/// Whether the task `owner` waits, directly or through other tasks, for one of `requesters`.
///
/// A wait can outlive its evaluation until its thread wakes. A task that ended waits for nothing, so such a wait leads
/// nowhere. A wait for a superseded evaluation can still lead somewhere. The fact is then computed once more.
fn waits_for_any(waits: &[Wait], owner: FactTaskIdentity, requesters: &[FactTaskContext]) -> bool {
    let includes = |contexts: &[FactTaskContext], task| contexts.iter().any(|context| context.identity() == task);

    let mut pending = vec![owner];
    let mut visited = BTreeSet::from([owner]);

    while let Some(current) = pending.pop() {
        if includes(requesters, current) {
            return true;
        }

        let owners = waits
            .iter()
            .filter(|wait| includes(&wait.requesters, current))
            .map(|wait| wait.owner);

        pending.extend(owners.filter(|owner| visited.insert(*owner)));
    }

    false
}

/// The registered wait of a thread, which lasts as long as the guard.
pub(crate) struct WaitGuard<'a> {
    runtime: &'a FactRuntime,
    requesters: Arc<[FactTaskContext]>,
    owner: FactTaskIdentity,
}

impl Drop for WaitGuard<'_> {
    fn drop(&mut self) {
        // Preserve an existing unwind if wait cleanup also encounters poisoned state.
        let Ok(mut waits) = self.runtime.waits.lock() else {
            assert!(std::thread::panicking(), "query guard state must remain unpoisoned");

            return;
        };

        // Threads that continue the same evaluations can wait for the same task. Their waits are equal, so any one goes.
        let index = waits
            .iter()
            .position(|wait| wait.owner == self.owner && Arc::ptr_eq(&wait.requesters, &self.requesters))
            .expect("a guarded wait is registered");

        waits.swap_remove(index);
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::sync::{Arc, Mutex};

    use bray_declarations::ModulePartId;
    use bray_source::SourceId;

    use super::{FactEvaluationTestObserver, FactRuntime};
    use crate::WorkerBudget;
    use crate::fact::task::{RecordedDependencies, run_with_evaluations};
    use crate::fact::{CancellationToken, CompilationFactKey, CompilationInputKey, CompilationInputs, FactCell};

    #[test]
    fn evaluation_observation_records_only_started_computations() {
        let runtime = FactRuntime::default();
        let cancellation = CancellationToken::new();
        let cell = FactCell::new();
        let observed = Arc::new(Mutex::new(Vec::new()));
        let observer_keys = Arc::clone(&observed);

        runtime
            .set_test_observer(FactEvaluationTestObserver::new(move |key| {
                observer_keys
                    .lock()
                    .unwrap_or_else(|_| panic!("evaluation log must remain available"))
                    .push(key.clone());
            }))
            .unwrap_or_else(|error| panic!("runtime must accept test observation: {error:?}"));

        let first = cell.get_or_compute(&runtime, CompilationFactKey::SyntaxTree, &cancellation, || Ok(7_u32));

        let repeated = cell.get_or_compute(&runtime, CompilationFactKey::SyntaxTree, &cancellation, || Ok(9_u32));

        assert_eq!(first, Ok(&7));
        assert_eq!(repeated, Ok(&7));

        assert_eq!(
            *observed
                .lock()
                .unwrap_or_else(|_| panic!("evaluation log must remain available")),
            [CompilationFactKey::SyntaxTree]
        );
    }

    #[test]
    fn input_fingerprints_drive_exact_transitive_reuse() {
        let mut runtime = FactRuntime::default();
        let input_key = CompilationInputKey::SourceDiagnostics;
        let mut inputs = CompilationInputs::default();

        inputs.insert(input_key.clone(), &7_u8);
        runtime.set_inputs(inputs.clone());

        let cancellation = CancellationToken::new();
        let source = FactCell::new();
        let consumer = FactCell::new();
        let source_key = CompilationFactKey::SyntaxTree;
        let consumer_key = CompilationFactKey::DeclarationTable;

        let result = consumer.get_or_compute(&runtime, consumer_key.clone(), &cancellation, || {
            source.get_or_compute(&runtime, source_key.clone(), &cancellation, || {
                runtime.record_input(input_key.clone())?;

                Ok(11_u8)
            })?;

            Ok(13_u8)
        });

        assert_eq!(result, Ok(&13));

        let (_, unchanged) = runtime.updated(WorkerBudget::serial(), inputs, None, &[]);

        assert_eq!(unchanged.retained, BTreeSet::from([source_key.clone(), consumer_key.clone()]));

        let mut changed_inputs = CompilationInputs::default();

        changed_inputs.insert(input_key, &8_u8);

        let (_, changed) = runtime.updated(WorkerBudget::serial(), changed_inputs, None, &[]);

        assert!(changed.retained.is_empty());
    }

    #[test]
    fn snapshot_local_semantic_keys_are_not_compared_across_snapshots() {
        let mut runtime = FactRuntime::default();
        let key = CompilationFactKey::ModuleContributionGate(ModulePartId::new(7));
        let mut inputs = CompilationInputs::default();

        inputs.insert(CompilationInputKey::SourceSet, &[1_u8]);
        runtime.set_inputs(inputs);

        runtime.record(Arc::new(key), RecordedDependencies::default());

        let mut updated_inputs = CompilationInputs::default();

        updated_inputs.insert(CompilationInputKey::SourceSet, &[2_u8]);

        let (_, reusable) = runtime.updated(WorkerBudget::serial(), updated_inputs, None, &[]);

        assert!(reusable.retained.is_empty());
    }

    #[test]
    fn a_runtime_without_records_computes_each_fact_once_and_offers_none_for_reuse() {
        let mut runtime = FactRuntime::default();

        assert!(runtime.has_reusable_results());

        runtime.stop_recording();

        let cancellation = CancellationToken::new();
        let source = FactCell::new();
        let consumer = FactCell::new();

        for repeated in [false, true] {
            let result = consumer.get_or_compute(&runtime, CompilationFactKey::DeclarationTable, &cancellation, || {
                assert!(!repeated, "the value is published");

                runtime.record_input(CompilationInputKey::SourceDiagnostics)?;

                source
                    .get_or_compute(&runtime, CompilationFactKey::SyntaxTree, &cancellation, || Ok(11_u8))
                    .copied()
            });

            assert_eq!(result, Ok(&11));
        }

        runtime
            .record_answered_request(&CompilationFactKey::SyntaxTree)
            .expect("a request outside of an evaluation needs no record");

        assert_eq!(runtime.dependencies(&CompilationFactKey::DeclarationTable), Ok(None));
        assert!(!runtime.has_reusable_results());
    }

    #[test]
    fn deep_and_expansion_heavy_invalidation_is_iterative_and_precise() {
        const DEPTH: u32 = 20_000;
        const WIDTH: u32 = 20_000;

        let mut runtime = FactRuntime::default();
        let deep_root = source_syntax_key(0);
        let wide_root = CompilationFactKey::SyntaxTree;
        let unrelated = CompilationFactKey::CheckDiagnostics;

        let mut previous_inputs = CompilationInputs::default();

        previous_inputs.insert(CompilationInputKey::SourceDiagnostics, &0_u8);
        previous_inputs.insert(CompilationInputKey::ProductKind, &0_u8);
        runtime.set_inputs(previous_inputs);

        let record = |key, dependencies| {
            runtime
                .record(Arc::new(key), dependencies)
                .expect("a new runtime keeps records")
        };

        let mut deepest = record(
            deep_root.clone(),
            RecordedDependencies::of_input(CompilationInputKey::SourceDiagnostics),
        );

        for index in 1..DEPTH {
            let key = source_syntax_key(index);

            deepest = record(key, RecordedDependencies::of_fact(deepest));
        }

        let widest = record(
            wide_root.clone(),
            RecordedDependencies::of_input(CompilationInputKey::ProductKind),
        );

        for index in 0..WIDTH {
            let key = declaration_chunk_key(index);

            record(key, RecordedDependencies::of_fact(widest));
        }

        record(unrelated.clone(), RecordedDependencies::default());

        let mut updated_inputs = CompilationInputs::default();

        updated_inputs.insert(CompilationInputKey::SourceDiagnostics, &1_u8);
        updated_inputs.insert(CompilationInputKey::ProductKind, &1_u8);

        let (_, reusable) = runtime.updated(WorkerBudget::serial(), updated_inputs, None, &[]);

        assert_eq!(reusable.retained, BTreeSet::from([unrelated]));
        assert!(!reusable.retained.contains(&deep_root));
        assert!(!reusable.retained.contains(&wide_root));
        assert!(!reusable.retained.contains(&source_syntax_key(DEPTH - 1)));
        assert!(!reusable.retained.contains(&declaration_chunk_key(WIDTH - 1)));
    }

    #[test]
    fn non_frozen_facts_retain_the_rejected_fact_identity() {
        let runtime = FactRuntime::default();

        let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            runtime.record_frozen_fact(&CompilationFactKey::CheckDiagnostics)
        }))
        .expect_err("compiler invariant must panic");

        let message = bray_testing::panic_payload_text(panic.as_ref());

        assert!(message.contains("InvalidFrozenFact"));
    }

    #[test]
    fn poisoned_dependency_state_reports_the_runtime_component() {
        let runtime = FactRuntime::default();

        let _ = catch_unwind(AssertUnwindSafe(|| {
            let _records = runtime.records(None);

            panic!("poison runtime dependency state");
        }));

        let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            runtime.dependencies(&CompilationFactKey::SyntaxTree)
        }))
        .expect_err("compiler invariant must panic");

        let message = bray_testing::panic_payload_text(panic.as_ref());

        assert!(message.contains("SynchronizationPoisoned"));
        assert!(message.contains("SyntaxTree"));
    }

    #[test]
    fn a_task_waits_until_its_last_thread_stops_waiting() {
        let runtime = FactRuntime::default();

        let task = |key: CompilationFactKey| {
            runtime
                .task_with_cycle_key(key.into(), None)
                .expect("a new runtime has free task identities")
        };

        let parent = task(CompilationFactKey::CheckDiagnostics);
        let child = task(CompilationFactKey::DeclarationTable);
        let parents = Arc::from([parent.clone()]);
        let children = Arc::from([child.clone()]);

        let wait = |evaluations, owner| {
            run_with_evaluations(evaluations, || runtime.wait_for(owner)).expect("the evaluations are recording")
        };

        let first = wait(&parents, child.identity());
        let second = wait(&parents, child.identity());

        assert!(first.is_some() && second.is_some());

        drop(first);

        assert!(
            wait(&children, parent.identity()).is_none(),
            "each task would wait for the other"
        );

        drop(second);

        assert!(wait(&children, parent.identity()).is_some());
    }

    fn source_syntax_key(index: u32) -> CompilationFactKey {
        CompilationFactKey::SourceUnitSyntax(SourceId::new(index))
    }

    fn declaration_chunk_key(index: u32) -> CompilationFactKey {
        CompilationFactKey::DeclarationChunk(SourceId::new(index))
    }
}
