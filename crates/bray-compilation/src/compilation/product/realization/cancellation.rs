use std::collections::{BTreeMap, BTreeSet};

use bray_codegen::{CodegenInstance, CodegenInstanceKey};
use bray_ir::{MirBlock, MirCallTarget, MirOperationKind, MirTerminatorKind, MirUnit, MirUnitKey};
use bray_runtime_interface::RuntimeAbiRole;
use bray_symbols::SemanticValueStore;

use super::super::specialization::ConcreteCodegenInstance;

/// Returns the functions that can never observe the cancellation of the current run.
///
/// A function observes it through an operation of its own, through a lifecycle that it runs, or through a call that can
/// end cancelled. A function without a body can observe it, unless its declaration rules out that the call ends early.
pub(in crate::compilation::product) fn cancellation_free_instances<'a>(
    instances: impl IntoIterator<Item = (&'a CodegenInstance, &'a ConcreteCodegenInstance)>,
    values: &SemanticValueStore,
) -> BTreeSet<CodegenInstanceKey> {
    let mut free = BTreeSet::new();
    let mut dependents = BTreeMap::<_, Vec<_>>::new();
    let mut observing = Vec::new();

    for (instance, owner) in instances {
        let key = instance.key();

        let cancellable_calls = instance
            .mir()
            .blocks()
            .iter()
            .any(|block| can_end_cancelled(instance.mir(), block));

        if observes_cancellation(instance.mir()) || selects_hidden_value(instance.mir(), owner, values) {
            observing.push(key);
        } else {
            free.insert(key);
        }

        for dependency in instance.dependencies() {
            let dependency = dependency.instance();

            // The outcome of a lifecycle can join the cleanup of its caller without a check.
            if cancellable_calls || matches!(dependency.template(), MirUnitKey::GeneratedLifecycle(_)) {
                dependents.entry(dependency).or_default().push(key);
            }
        }
    }

    observing.extend(dependents.keys().filter(|dependency| !free.contains(*dependency)));

    // A cycle of functions observes cancellation only if one of them does.
    while let Some(key) = observing.pop() {
        observing.extend(
            dependents
                .remove(key)
                .into_iter()
                .flatten()
                .filter(|dependent| free.remove(dependent)),
        );
    }

    // The set outlives the borrowed instances.
    free.into_iter().cloned().collect()
}

/// Returns whether a lifecycle destroys the value that a box of a trait view hides, about which nothing is known here.
fn selects_hidden_value(mir: &MirUnit, owner: &ConcreteCodegenInstance, values: &SemanticValueStore) -> bool {
    mir.operations()
        .iter()
        .flat_map(|operation| operation.kind().helper_references())
        .any(|helper| owner.ends_hidden_box(&helper, values))
}

/// Returns whether a unit observes the cancellation of the current run by itself, apart from the functions it names.
fn observes_cancellation(mir: &MirUnit) -> bool {
    let operations = mir.operations().iter().any(|operation| match operation.kind() {
        MirOperationKind::Async(_) | MirOperationKind::Host(_) => true,
        MirOperationKind::Call(call) => matches!(
            call.target(),
            MirCallTarget::Runtime(runtime) if matches!(
                runtime.role(),
                RuntimeAbiRole::CurrentRunCancellationObservation | RuntimeAbiRole::CurrentRunCancellationDelivery
            )
        ),
        _ => false,
    });

    operations
        || mir.blocks().iter().any(|block| match block.terminator().kind() {
            // The function behind a callable value is unknown here.
            MirTerminatorKind::CheckCallOutcome { .. } => can_end_cancelled(mir, block) && calls_indirectly(mir, block),
            MirTerminatorKind::InlineAssembly(_)
            | MirTerminatorKind::Suspend { .. }
            | MirTerminatorKind::ForwardRunResult { .. } => true,
            // These end a function as cancelled without asking whether the current run is.
            MirTerminatorKind::PropagateCancellation { .. }
            | MirTerminatorKind::CancelCurrentRun { .. }
            | MirTerminatorKind::Goto(_)
            | MirTerminatorKind::Branch { .. }
            | MirTerminatorKind::PatternBranch { .. }
            | MirTerminatorKind::Switch { .. }
            | MirTerminatorKind::Return { .. }
            | MirTerminatorKind::Unreachable
            | MirTerminatorKind::BeginCleanup(_)
            | MirTerminatorKind::ContinueCleanup(_)
            | MirTerminatorKind::Panic { .. }
            | MirTerminatorKind::PropagatePanic { .. } => false,
        })
}

/// Returns whether the block ends with a call that can end cancelled.
fn can_end_cancelled(mir: &MirUnit, block: &MirBlock) -> bool {
    let MirTerminatorKind::CheckCallOutcome { cancelled, .. } = block.terminator().kind() else {
        return false;
    };

    let target = mir
        .block(cancelled.target())
        .expect("checked call outcome retains its cancelled route");

    // Lowering leaves the cancelled route of a call that cannot cancel unreachable.
    !(target.operations().is_empty() && matches!(target.terminator().kind(), MirTerminatorKind::Unreachable))
}

fn calls_indirectly(mir: &MirUnit, block: &MirBlock) -> bool {
    block
        .operations()
        .last()
        .and_then(|operation| mir.operation(*operation))
        .is_some_and(|operation| {
            matches!(
                operation.kind(),
                MirOperationKind::Call(call) if matches!(call.target(), MirCallTarget::Indirect { .. })
            )
        })
}
