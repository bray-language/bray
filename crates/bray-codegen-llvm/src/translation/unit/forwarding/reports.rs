use std::collections::{BTreeMap, BTreeSet};

use bray_ir::{
    MirBlockId, MirOperand, MirOperationId, MirOperationKind, MirPlace, MirStorageId, MirStoreKind, MirTerminatorKind,
    MirUnit, MirValueId,
};

use super::ResidentReport;
use super::returned::value_uses;

/// Reports that their producers write straight into the storage that first receives
/// them, so the intermediate report storage or block parameter is never materialized.
#[derive(Default)]
pub(in crate::translation::unit) struct ForwardedReports {
    destinations: BTreeMap<MirBlockId, MirPlace>,
    parameters: BTreeMap<MirValueId, MirPlace>,
    results: BTreeMap<MirOperationId, ReportDestination>,
    constructed: BTreeMap<MirValueId, MirPlace>,
    /// The report storages of calls that pass on what the call writes, each with the storage where that rests instead.
    passed: BTreeSet<(MirStorageId, MirStorageId)>,
    direct_panics: BTreeSet<MirBlockId>,
    moves: BTreeSet<MirOperationId>,
}

/// Where a report construction writes its report.
pub(in crate::translation::unit) enum ReportDestination {
    /// The storage its only use initializes.
    Place(MirPlace),
    /// The incoming outcome, because its block panics directly to the caller. A unit without an outcome writes the
    /// storage that the block panics with, if there is one.
    Outcome(Option<MirPlace>),
}

impl ForwardedReports {
    /// Returns the destination a failure route into `target` takes its report into.
    pub(in crate::translation::unit) fn destination(&self, target: MirBlockId) -> Option<&MirPlace> {
        self.destinations.get(&target)
    }

    /// Returns the storage each incoming edge initializes in place of this parameter.
    pub(in crate::translation::unit) fn parameter(&self, parameter: MirValueId) -> Option<&MirPlace> {
        self.parameters.get(&parameter)
    }

    /// Returns whether the report that an edge carries already rests in `destination`, so that an edge to a parameter
    /// resting there transfers nothing.
    pub(in crate::translation::unit) fn rests_in(&self, report: &MirOperand, destination: &MirPlace) -> bool {
        match report {
            MirOperand::Value(value) => {
                self.parameters.get(value) == Some(destination) || self.constructed.get(value) == Some(destination)
            }
            MirOperand::Move(place) => self.passed.contains(&(place.storage(), destination.storage())),
            _ => false,
        }
    }

    /// Returns where a report construction writes its report instead of producing a value.
    pub(in crate::translation::unit) fn result(&self, operation: MirOperationId) -> Option<&ReportDestination> {
        self.results.get(&operation)
    }

    /// Returns whether a block's panic only publishes a report constructed in the outcome.
    pub(in crate::translation::unit) fn is_direct_panic(&self, block: MirBlockId) -> bool {
        self.direct_panics.contains(&block)
    }

    /// Returns whether a move is already performed by its producer.
    pub(in crate::translation::unit) fn is_forwarded(&self, operation: MirOperationId) -> bool {
        self.moves.contains(&operation)
    }
}

/// Finds report transfers that can initialize their destination directly. A failure
/// edge forwards when its single-predecessor target moves the otherwise unused edge
/// report, or only carries it on to a parameter that forwards. A report block parameter
/// forwards when its only use initializes a storage, or propagates it where the resident
/// report may already hold it.
pub(in crate::translation::unit) fn forwarded_reports(
    unit: &MirUnit,
    is_report: impl Fn(bray_symbols::TypeId) -> bool,
    resident: Option<&ResidentReport>,
) -> ForwardedReports {
    let mut forwarded = ForwardedReports::default();

    forward_failure_edges(unit, &mut forwarded);
    forward_parameters(unit, &is_report, resident, &mut forwarded);
    forward_carried_failures(unit, resident, &mut forwarded);
    forward_constructions(unit, &mut forwarded);

    forwarded
}

fn forward_failure_edges(unit: &MirUnit, forwarded: &mut ForwardedReports) {
    forward_failures(unit, forwarded, |_, target, report| {
        let (operation, destination) = first_report_move(unit, target, report)?;

        Some(Failure {
            target,
            destination,
            references: 1,
            moved: Some(operation),
        })
    });
}

/// Lets a call write its report where the parameters rest that the blocks after its failure carry it to.
fn forward_carried_failures(unit: &MirUnit, resident: Option<&ResidentReport>, forwarded: &mut ForwardedReports) {
    forward_failures(unit, forwarded, |forwarded, target, report| {
        if !unit.block(target)?.parameters().is_empty() {
            return None;
        }

        let (destination, references) =
            carried_destination(unit, forwarded, target, &MirOperand::Move(report.clone()))?;

        (!is_overwritten(unit, resident, target, &destination)).then_some(Failure {
            target,
            destination,
            references,
            moved: None,
        })
    });
}

/// A block that runs after the failure of a call, and the storage that first receives the report there.
struct Failure {
    target: MirBlockId,
    destination: MirPlace,
    /// How often the block names the report of the call.
    references: usize,
    /// The operation that moves the report. Without one, the edges of the block carry it.
    moved: Option<MirOperationId>,
}

/// Forwards the report of each call for which `receive` finds all blocks that receive it.
fn forward_failures(
    unit: &MirUnit,
    forwarded: &mut ForwardedReports,
    receive: impl Fn(&ForwardedReports, MirBlockId, &MirPlace) -> Option<Failure>,
) {
    let mut predecessors = BTreeMap::<MirBlockId, usize>::new();
    let mut references = BTreeMap::<MirStorageId, usize>::new();

    for block in unit.blocks() {
        block
            .terminator()
            .kind()
            .for_each_successor(|successor| *predecessors.entry(successor).or_default() += 1);

        bray_ir::for_each_terminator_storage(block.terminator().kind(), |storage| {
            *references.entry(storage).or_default() += 1;
        });

        for operation in block.operations() {
            let operation = unit.operation(*operation).expect("MIR block retains its operations");

            bray_ir::for_each_operation_storage(operation.kind(), |storage| {
                *references.entry(storage).or_default() += 1;
            });
        }
    }

    for block in unit.blocks() {
        let MirTerminatorKind::CheckCallOutcome { panicked, cancelled, .. } = block.terminator().kind() else {
            continue;
        };

        let report = panicked.report();

        if !report.projections().is_empty() || cancelled.report() != report {
            continue;
        }

        let mut candidates = Vec::<Failure>::new();
        let mut terminator_references = 0;

        bray_ir::for_each_terminator_storage(block.terminator().kind(), |storage| {
            terminator_references += usize::from(storage == report.storage());
        });

        for target in [panicked.target(), cancelled.target()] {
            if super::super::edge::empty_unreachable_target(unit, target)
                || candidates.iter().any(|existing| existing.target == target)
            {
                continue;
            }

            let Some(failure) = (predecessors.get(&target) == Some(&1) && target != unit.entry())
                .then(|| receive(forwarded, target, report))
                .flatten()
            else {
                candidates.clear();

                break;
            };

            candidates.push(failure);
        }

        // Nothing else may refer to the report.
        let expected = terminator_references + candidates.iter().map(|candidate| candidate.references).sum::<usize>();

        if candidates.is_empty() || references.get(&report.storage()) != Some(&expected) {
            continue;
        }

        for Failure { target, destination, moved, .. } in candidates {
            match moved {
                Some(operation) => {
                    forwarded.moves.insert(operation);
                }
                None => {
                    forwarded.passed.insert((report.storage(), destination.storage()));
                }
            }

            forwarded.destinations.insert(target, destination);
        }
    }
}

fn forward_parameters(
    unit: &MirUnit,
    is_report: &impl Fn(bray_symbols::TypeId) -> bool,
    resident: Option<&ResidentReport>,
    forwarded: &mut ForwardedReports,
) {
    let uses = value_uses(unit);
    let mut entering = BTreeMap::<MirBlockId, Vec<&MirTerminatorKind>>::new();

    for block in unit.blocks() {
        let terminator = block.terminator().kind();

        terminator.for_each_edge(|edge| entering.entry(edge.target()).or_default().push(terminator));
    }

    // Each incoming edge writes the destination before its other arguments settle.
    let is_free = |block: MirBlockId, index: usize, destination: &MirPlace| {
        entering.get(&block).is_none_or(|terminators| {
            terminators
                .iter()
                .all(|terminator| only_carries(terminator, block, index, destination))
        })
    };

    for (id, block) in unit.blocks_with_ids() {
        for (index, parameter) in block.parameters().iter().enumerate() {
            let ty = unit.value(*parameter).expect("block parameter has its checked type").ty();

            if !is_report(ty) || uses.get(parameter) != Some(&1) {
                continue;
            }

            if let Some(destination) =
                resident.and_then(|resident| propagated_destination(unit, resident, id, *parameter))
                && is_free(id, index, &destination)
            {
                forwarded.parameters.insert(*parameter, destination);

                continue;
            }

            let Some((operation, destination)) = first_parameter_move(unit, id, *parameter, ty) else {
                continue;
            };

            if !is_free(id, index, &destination) {
                continue;
            }

            forwarded.parameters.insert(*parameter, destination);
            forwarded.moves.insert(operation);
        }
    }

    // A parameter that its block only carries on to parameters resting in one storage rests
    // there too, so cleanup edges pass a report along without materializing it.
    loop {
        let mut changed = false;

        for (id, block) in unit.blocks_with_ids() {
            for (index, parameter) in block.parameters().iter().enumerate() {
                let ty = unit.value(*parameter).expect("block parameter has its checked type").ty();

                if !is_report(ty) || forwarded.parameters.contains_key(parameter) {
                    continue;
                }

                let Some((destination, references)) =
                    carried_destination(unit, forwarded, id, &MirOperand::Value(*parameter))
                else {
                    continue;
                };

                if uses.get(parameter) != Some(&references)
                    || is_overwritten(unit, resident, id, &destination)
                    || !is_free(id, index, &destination)
                {
                    continue;
                }

                forwarded.parameters.insert(*parameter, destination);
                changed = true;
            }
        }

        if !changed {
            break;
        }
    }
}

/// Returns whether a call in `block` can write to the outcome while the report rests there as `destination`. Calls do
/// that outside the region of the resident report.
fn is_overwritten(
    unit: &MirUnit,
    resident: Option<&ResidentReport>,
    block: MirBlockId,
    destination: &MirPlace,
) -> bool {
    resident.is_some_and(|resident| resident.storage() == destination.storage() && !resident.may_be_live(block))
        && unit.block(block).is_some_and(|block| !block.operations().is_empty())
}

/// Returns whether a terminator touches `destination` only to move it whole into the
/// parameter of `target` at `index`, which leaves a report resting there in place.
fn only_carries(terminator: &MirTerminatorKind, target: MirBlockId, index: usize, destination: &MirPlace) -> bool {
    let operand = MirOperand::Move(destination.clone());
    let mut carried = 0;

    terminator.for_each_edge(|edge| {
        carried += usize::from(edge.target() == target && edge.arguments().get(index) == Some(&operand));
    });

    // A panic terminator names its report besides carrying it along its cleanup edge.
    let named =
        usize::from(carried > 0 && matches!(terminator, MirTerminatorKind::Panic { report, .. } if report == &operand));

    let mut references = 0;

    bray_ir::for_each_terminator_storage(terminator, |storage| {
        references += usize::from(storage == destination.storage());
    });

    references == carried + named
}

/// Returns the resident report when a block's only work on `parameter` propagates it. The
/// resident report must rest there throughout the block, so its calls leave the outcome alone.
fn propagated_destination(
    unit: &MirUnit,
    resident: &ResidentReport,
    block: MirBlockId,
    parameter: MirValueId,
) -> Option<MirPlace> {
    let home = unit.block(block)?;

    let (MirTerminatorKind::PropagatePanic { report, .. } | MirTerminatorKind::PropagateCancellation { report, .. }) =
        home.terminator().kind()
    else {
        return None;
    };

    let ty = unit.storage(resident.storage())?.ty();

    if report != &MirOperand::Value(parameter)
        || unit.value(parameter)?.ty() != ty
        || !resident.may_be_live(block)
        || touches(unit, home, resident.storage())
    {
        return None;
    }

    Some(MirPlace::new(resident.storage(), [], ty))
}

/// Returns whether an operation of `block` refers to `storage`.
fn touches(unit: &MirUnit, block: &bray_ir::MirBlock, storage: MirStorageId) -> bool {
    let mut touched = false;

    for operation in block.operations() {
        bray_ir::for_each_operation_storage(
            unit.operation(*operation).expect("MIR block retains its operations").kind(),
            |referenced| touched |= referenced == storage,
        );
    }

    touched
}

/// Returns the storage a report rests in when its block's terminator only carries it along
/// edges to parameters that all rest in that storage, and the block never touches it. Also
/// returns how often the terminator names the report, so that callers can rule out other uses.
fn carried_destination(
    unit: &MirUnit,
    forwarded: &ForwardedReports,
    block: MirBlockId,
    operand: &MirOperand,
) -> Option<(MirPlace, usize)> {
    let home = unit.block(block)?;
    let terminator = home.terminator().kind();
    let mut destination: Option<MirPlace> = None;
    let mut carried = 0;
    let mut consistent = true;

    terminator.for_each_edge(|edge| {
        let parameters = unit.block(edge.target()).map(bray_ir::MirBlock::parameters);

        for (index, argument) in edge.arguments().iter().enumerate() {
            if argument != operand {
                continue;
            }

            carried += 1;

            let target = parameters
                .and_then(|parameters| parameters.get(index))
                .and_then(|parameter| forwarded.parameters.get(parameter));

            match (target, &destination) {
                (Some(target), None) => destination = Some(target.clone()),
                (Some(target), Some(existing)) if target == existing => {}
                _ => consistent = false,
            }
        }
    });

    // A panic terminator names its report besides carrying it along its cleanup edge.
    let named = usize::from(matches!(terminator, MirTerminatorKind::Panic { report, .. } if report == operand));

    let destination = destination.filter(|_| consistent)?;

    let mut touched = touches(unit, home, destination.storage());

    bray_ir::for_each_terminator_storage(terminator, |storage| {
        touched |= storage == destination.storage();
    });

    (!touched).then_some((destination, carried + named))
}

fn forward_constructions(unit: &MirUnit, forwarded: &mut ForwardedReports) {
    let uses = value_uses(unit);

    for (id, block) in unit.blocks_with_ids() {
        let operations = block.operations();

        for (position, operation_id) in operations.iter().enumerate() {
            let operation = unit.operation(*operation_id).expect("MIR block retains its operations");

            let (MirOperationKind::PanicReport { .. }, Some(result)) = (operation.kind(), operation.result()) else {
                continue;
            };

            let value = MirOperand::Value(result);
            let terminator = block.terminator().kind();
            let mut panic_uses = 0;

            terminator.for_each_input(|operand| panic_uses += usize::from(operand == &value));

            terminator.for_each_edge(|edge| {
                panic_uses += edge.arguments().iter().filter(|argument| *argument == &value).count();
            });

            // The block's direct panic to the caller holds every use of the report.
            let is_direct = |raised: &MirOperand| match terminator {
                MirTerminatorKind::Panic { report, .. } => {
                    report == raised && super::super::propagation::direct_panic(unit, terminator)
                }
                MirTerminatorKind::PropagatePanic { report, .. } => report == raised,
                _ => false,
            };

            if position + 1 == operations.len() && uses.get(&result) == Some(&panic_uses) && is_direct(&value) {
                forwarded.results.insert(*operation_id, ReportDestination::Outcome(None));
                forwarded.direct_panics.insert(id);

                continue;
            }

            // The panic can also take the report from a temporary, which nothing reads afterwards.
            if let [moved] = operations[position + 1..]
                && let Some(place) = super::super::propagation::moved_report(
                    unit,
                    unit.operation(moved).expect("MIR block retains its operations").kind(),
                    &value,
                )
                && uses.get(&result) == Some(&1)
                && is_direct(&MirOperand::Move(place.clone()))
            {
                forwarded
                    .results
                    .insert(*operation_id, ReportDestination::Outcome(Some(place.clone())));

                forwarded.moves.insert(moved);
                forwarded.direct_panics.insert(id);

                continue;
            }

            // A report that cleanup edges carry to one slot is constructed in that slot.
            if position + 1 == operations.len()
                && let Some((destination, references)) = carried_destination(unit, forwarded, id, &value)
                && uses.get(&result) == Some(&references)
            {
                forwarded.constructed.insert(result, destination.clone());

                forwarded.results.insert(*operation_id, ReportDestination::Place(destination));

                continue;
            }

            if uses.get(&result) != Some(&1) {
                continue;
            }

            let mut earlier = BTreeSet::new();

            for later in &operations[position + 1..] {
                let later_operation = unit.operation(*later).expect("MIR block retains its operations");

                let mut reads = false;

                later_operation.kind().for_each_operand(|operand| reads |= operand == &value);

                if !reads {
                    bray_ir::for_each_operation_storage(later_operation.kind(), |storage| {
                        earlier.insert(storage);
                    });

                    continue;
                }

                // Operations before the store run after the report reaches its destination.
                if let MirOperationKind::Store {
                    kind: MirStoreKind::Initialize,
                    destination,
                    value: stored,
                } = later_operation.kind()
                    && stored == &value
                    && destination.projections().is_empty()
                    && !earlier.contains(&destination.storage())
                {
                    forwarded
                        .results
                        .insert(*operation_id, ReportDestination::Place(destination.clone()));

                    forwarded.moves.insert(*later);
                }

                break;
            }
        }
    }
}

fn first_parameter_move(
    unit: &MirUnit,
    target: MirBlockId,
    parameter: MirValueId,
    ty: bray_symbols::TypeId,
) -> Option<(MirOperationId, MirPlace)> {
    let value = MirOperand::Value(parameter);
    let mut earlier = BTreeSet::new();

    for id in unit.block(target)?.operations() {
        let operation = unit.operation(*id).expect("MIR block retains its operations");

        let mut reads = false;

        operation.kind().for_each_operand(|operand| reads |= operand == &value);

        if !reads {
            bray_ir::for_each_operation_storage(operation.kind(), |storage| {
                earlier.insert(storage);
            });

            continue;
        }

        let MirOperationKind::Store {
            kind: MirStoreKind::Initialize,
            destination,
            value: stored,
        } = operation.kind()
        else {
            return None;
        };

        // Earlier operations run after the edges write the destination, so they must not see it.
        return (stored == &value
            && destination.projections().is_empty()
            && destination.ty() == ty
            && !earlier.contains(&destination.storage()))
        .then(|| (*id, destination.clone()));
    }

    None
}

fn first_report_move(unit: &MirUnit, target: MirBlockId, report: &MirPlace) -> Option<(MirOperationId, MirPlace)> {
    let block = unit.block(target)?;

    if !block.parameters().is_empty() {
        return None;
    }

    let mut earlier = BTreeSet::new();

    for id in block.operations() {
        let operation = unit.operation(*id).expect("MIR block retains its operations");

        let mut storages = BTreeSet::new();

        bray_ir::for_each_operation_storage(operation.kind(), |storage| {
            storages.insert(storage);
        });

        if !storages.contains(&report.storage()) {
            earlier.extend(storages);

            continue;
        }

        let MirOperationKind::Store {
            kind: MirStoreKind::Initialize,
            destination,
            value: MirOperand::Move(moved),
        } = operation.kind()
        else {
            return None;
        };

        // Earlier operations run after the route takes the report, so they must not see the destination.
        return (moved == report
            && destination.projections().is_empty()
            && destination.storage() != report.storage()
            && destination.ty() == report.ty()
            && !earlier.contains(&destination.storage()))
        .then(|| (*id, destination.clone()));
    }

    None
}

#[cfg(test)]
mod tests {
    use bray_ir::{
        MirBlockId, MirBlockKind, MirCallReportEdge, MirEdge, MirOperand, MirOperationKind, MirPlace,
        MirRuntimeReference, MirSourceAnchor, MirStorageKind, MirStoreKind, MirTerminatorKind, MirUnit, MirValueId,
    };
    use bray_runtime_interface::RuntimeAbiRole;

    use super::super::fixture::{Fixture, constructed, fixture};
    use super::super::resident_report;
    use super::forwarded_reports;

    fn forwarded(unit: &MirUnit, panicked: MirBlockId) -> Option<MirPlace> {
        forwarded_reports(unit, |_| true, None).destination(panicked).cloned()
    }

    #[test]
    fn failure_routes_take_reports_into_their_first_destination() {
        let Fixture { builder, entry, panicked, primary, .. } = fixture();

        let unit = builder.finish(entry);
        let reports = forwarded_reports(&unit, |_| true, None);

        assert_eq!(reports.destination(panicked), Some(&primary));

        let moved = unit
            .block(panicked)
            .and_then(|block| block.operations().first())
            .copied()
            .expect("the panic route retains its move");

        assert!(reports.is_forwarded(moved));
    }

    #[test]
    fn reports_with_other_readers_keep_their_storage() {
        let Fixture { mut builder, source, entry, panicked, report, .. } = fixture();

        let other = builder
            .push_storage(source.clone(), MirStorageKind::Temporary, report.ty())
            .expect("fixture storage must fit its identity space");

        builder
            .push_operation(
                panicked,
                source,
                MirOperationKind::Store {
                    kind: MirStoreKind::Initialize,
                    destination: MirPlace::new(other, [], report.ty()),
                    value: MirOperand::Move(report),
                },
                None,
            )
            .expect("fixture operation must fit its identity space");

        let unit = builder.finish(entry);

        assert_eq!(forwarded(&unit, panicked), None);
    }

    #[test]
    fn shared_failure_targets_keep_their_storage() {
        let Fixture { mut builder, source, entry, panicked, .. } = fixture();

        let shared = builder
            .push_block(source.clone(), MirBlockKind::Ordinary)
            .expect("fixture block must fit its identity space");

        builder.set_terminator(shared, source, MirTerminatorKind::Goto(MirEdge::new(panicked, [])));

        let unit = builder.finish(entry);

        assert_eq!(forwarded(&unit, panicked), None);
    }

    #[test]
    fn destination_readers_on_other_paths_keep_forwarding() {
        let Fixture {
            mut builder,
            source,
            entry,
            panicked,
            report,
            primary,
            ..
        } = fixture();

        let unit = {
            let earlier = builder
                .push_storage(source.clone(), MirStorageKind::Temporary, report.ty())
                .expect("fixture storage must fit its identity space");

            let reader = builder
                .push_block(source.clone(), MirBlockKind::Ordinary)
                .expect("fixture block must fit its identity space");

            builder
                .push_operation(
                    reader,
                    source.clone(),
                    MirOperationKind::Store {
                        kind: MirStoreKind::Initialize,
                        destination: MirPlace::new(earlier, [], report.ty()),
                        value: MirOperand::Move(primary.clone()),
                    },
                    None,
                )
                .expect("fixture operation must fit its identity space");

            builder.set_terminator(reader, source, MirTerminatorKind::Unreachable);

            builder.finish(entry)
        };

        // A reader elsewhere in the unit does not affect this route.
        assert_eq!(forwarded(&unit, panicked), Some(primary));
    }

    /// A join whose report parameter initializes `primary`, entered with `report` moved.
    fn joined(uses: usize) -> (MirUnit, MirValueId, MirPlace) {
        let Fixture { mut builder, source, entry, report, primary, .. } = fixture();

        let join = builder
            .push_block(source.clone(), MirBlockKind::Ordinary)
            .expect("fixture block must fit its identity space");

        let parameter = builder
            .push_block_parameter(join, source.clone(), report.ty())
            .expect("fixture parameter must fit its identity space");

        for _ in 0..uses {
            builder
                .push_operation(
                    join,
                    source.clone(),
                    MirOperationKind::Store {
                        kind: MirStoreKind::Initialize,
                        destination: primary.clone(),
                        value: MirOperand::Value(parameter),
                    },
                    None,
                )
                .expect("fixture operation must fit its identity space");
        }

        builder.set_terminator(join, source.clone(), MirTerminatorKind::Unreachable);

        let start = builder
            .push_block(source.clone(), MirBlockKind::Ordinary)
            .expect("fixture block must fit its identity space");

        builder.set_terminator(
            start,
            source,
            MirTerminatorKind::Goto(MirEdge::new(join, [MirOperand::Move(report)])),
        );

        (builder.finish(entry), parameter, primary)
    }

    #[test]
    fn report_parameters_initialize_their_single_destination() {
        let (unit, parameter, primary) = joined(1);

        let reports = forwarded_reports(&unit, |_| true, None);

        assert_eq!(reports.parameter(parameter), Some(&primary));
    }

    #[test]
    fn reused_report_parameters_keep_their_carrier() {
        let (unit, parameter, _) = joined(2);

        assert_eq!(forwarded_reports(&unit, |_| true, None).parameter(parameter), None);
    }

    #[test]
    fn other_parameters_keep_their_carrier() {
        let (unit, parameter, _) = joined(1);

        assert_eq!(forwarded_reports(&unit, |_| false, None).parameter(parameter), None);
    }

    #[test]
    fn constructed_reports_build_in_the_slot_they_initialize() {
        let (unit, construction, block, primary) = constructed(|builder, block, report, primary| {
            let source = MirSourceAnchor::from(bray_testing::test_bound_unit(612).key().source());

            builder
                .push_operation(
                    block,
                    source.clone(),
                    MirOperationKind::Store {
                        kind: MirStoreKind::Initialize,
                        destination: primary.clone(),
                        value: report,
                    },
                    None,
                )
                .expect("fixture operation must fit its identity space");

            builder.set_terminator(block, source, MirTerminatorKind::Unreachable);
        });

        let reports = forwarded_reports(&unit, |_| true, None);

        assert!(matches!(
            reports.result(construction),
            Some(super::ReportDestination::Place(place)) if *place == primary
        ));

        assert!(!reports.is_direct_panic(block));
    }

    #[test]
    fn directly_propagated_reports_build_in_the_outcome() {
        let (unit, construction, block, _) = constructed(|builder, block, report, _| {
            let source = MirSourceAnchor::from(bray_testing::test_bound_unit(612).key().source());
            let runtime = builder.target().runtime_abi();

            builder.set_terminator(
                block,
                source,
                MirTerminatorKind::PropagatePanic {
                    report,
                    runtime: MirRuntimeReference::new(RuntimeAbiRole::PanicPropagation, runtime),
                },
            );
        });

        let reports = forwarded_reports(&unit, |_| true, None);

        assert!(matches!(
            reports.result(construction),
            Some(super::ReportDestination::Outcome(None))
        ));

        assert!(reports.is_direct_panic(block));
    }

    #[test]
    fn directly_propagated_temporaries_build_in_the_outcome() {
        let mut stored = None;

        let (unit, construction, block, primary) = constructed(|builder, block, report, primary| {
            let source = MirSourceAnchor::from(bray_testing::test_bound_unit(612).key().source());
            let runtime = builder.target().runtime_abi();

            let store = builder
                .push_operation(
                    block,
                    source.clone(),
                    MirOperationKind::Store {
                        kind: MirStoreKind::Initialize,
                        destination: primary.clone(),
                        value: report,
                    },
                    None,
                )
                .expect("fixture operation must fit its identity space");

            stored = Some(store.operation());

            builder.set_terminator(
                block,
                source,
                MirTerminatorKind::PropagatePanic {
                    report: MirOperand::Move(primary.clone()),
                    runtime: MirRuntimeReference::new(RuntimeAbiRole::PanicPropagation, runtime),
                },
            );
        });

        let reports = forwarded_reports(&unit, |_| true, None);

        // A unit without an outcome still panics with the temporary.
        assert!(matches!(
            reports.result(construction),
            Some(super::ReportDestination::Outcome(Some(place))) if *place == primary
        ));

        assert!(reports.is_forwarded(stored.expect("the fixture stores its report")));
        assert!(reports.is_direct_panic(block));
    }

    #[test]
    fn cleanup_carried_panics_build_in_their_final_slot() {
        let mut carriers = Vec::new();

        let (unit, construction, _, primary) = constructed(|builder, block, report, primary| {
            let source = MirSourceAnchor::from(bray_testing::test_bound_unit(612).key().source());

            let broadcast = builder
                .push_block(source.clone(), MirBlockKind::CleanupBroadcast)
                .expect("fixture block must fit its identity space");

            let resolution = builder
                .push_block(source.clone(), MirBlockKind::LifecycleResolution)
                .expect("fixture block must fit its identity space");

            let [carried, received] = [broadcast, resolution].map(|target| {
                builder
                    .push_block_parameter(target, source.clone(), primary.ty())
                    .expect("fixture parameter must fit its identity space")
            });

            carriers.extend([carried, received]);

            builder.set_terminator(
                block,
                source.clone(),
                MirTerminatorKind::Panic {
                    report: report.clone(),
                    cleanup: bray_ir::MirCleanupEdge::new(
                        bray_ir::MirCleanupPhase::TaskCancellation,
                        MirEdge::new(broadcast, [report]),
                    ),
                },
            );

            builder.set_terminator(
                broadcast,
                source.clone(),
                MirTerminatorKind::ContinueCleanup(bray_ir::MirCleanupEdge::new(
                    bray_ir::MirCleanupPhase::LifecycleResolution,
                    MirEdge::new(resolution, [MirOperand::Value(carried)]),
                )),
            );

            builder
                .push_operation(
                    resolution,
                    source.clone(),
                    MirOperationKind::Store {
                        kind: MirStoreKind::Initialize,
                        destination: primary.clone(),
                        value: MirOperand::Value(received),
                    },
                    None,
                )
                .expect("fixture operation must fit its identity space");

            builder.set_terminator(resolution, source, MirTerminatorKind::Unreachable);
        });

        let reports = forwarded_reports(&unit, |_| true, None);

        assert!(matches!(
            reports.result(construction),
            Some(super::ReportDestination::Place(place)) if *place == primary
        ));

        for carrier in carriers {
            assert_eq!(reports.parameter(carrier), Some(&primary));
        }
    }

    /// A route that moves its report to a parameter whose block only propagates it. `work` adds operations there.
    fn propagated_parameter(
        work: impl FnOnce(&mut bray_ir::MirUnitBuilder, MirBlockId, &MirPlace),
    ) -> (MirUnit, MirValueId, MirPlace) {
        let Fixture { mut builder, source, entry, primary, .. } = fixture();
        let runtime = builder.target().runtime_abi();

        let [leaving, exit] = [MirBlockKind::Ordinary, MirBlockKind::LifecycleResolution].map(|kind| {
            builder
                .push_block(source.clone(), kind)
                .expect("fixture block must fit its identity space")
        });

        let parameter = builder
            .push_block_parameter(exit, source.clone(), primary.ty())
            .expect("fixture parameter must fit its identity space");

        work(&mut builder, exit, &primary);

        builder.set_terminator(
            leaving,
            source.clone(),
            MirTerminatorKind::Goto(MirEdge::new(exit, [MirOperand::Move(primary.clone())])),
        );

        builder.set_terminator(
            exit,
            source,
            MirTerminatorKind::PropagatePanic {
                report: MirOperand::Value(parameter),
                runtime: MirRuntimeReference::new(RuntimeAbiRole::PanicPropagation, runtime),
            },
        );

        (builder.finish(entry), parameter, primary)
    }

    fn resting_place(unit: &MirUnit, parameter: MirValueId) -> Option<MirPlace> {
        let resident = resident_report(unit, |_| true, |_| false).expect("the panic route propagates one slot");

        forwarded_reports(unit, |_| true, Some(&resident)).parameter(parameter).cloned()
    }

    #[test]
    fn propagated_parameters_leave_the_report_in_the_outcome() {
        let (unit, parameter, primary) = propagated_parameter(|_, _, _| {});

        assert_eq!(resting_place(&unit, parameter), Some(primary));
    }

    #[test]
    fn propagated_parameters_keep_their_carrier_when_the_slot_is_used_again() {
        let (unit, parameter, _) = propagated_parameter(|builder, exit, primary| {
            let source = MirSourceAnchor::from(bray_testing::test_bound_unit(612).key().source());

            builder
                .push_operation(
                    exit,
                    source,
                    MirOperationKind::Store {
                        kind: MirStoreKind::Initialize,
                        destination: primary.clone(),
                        value: MirOperand::Immediate {
                            value: bray_ir::MirImmediateValue::EmptyPanicReport,
                            ty: primary.ty(),
                        },
                    },
                    None,
                )
                .expect("fixture operation must fit its identity space");
        });

        assert_eq!(resting_place(&unit, parameter), None);
    }

    /// A call whose failure leads to a block that only carries the report on to where `primary` is propagated, after
    /// `work` in that block. Returns the unit, that block and the report of the call.
    fn carried_failure(
        work: impl FnOnce(&mut bray_ir::MirUnitBuilder, MirBlockId, &MirPlace),
    ) -> (MirUnit, MirBlockId, MirPlace, MirPlace) {
        let mut carried = None;

        let (unit, _, primary) = propagated_parameter(|builder, exit, primary| {
            let source = MirSourceAnchor::from(bray_testing::test_bound_unit(612).key().source());

            let [start, failed, unreachable] = std::array::from_fn(|_| {
                builder
                    .push_block(source.clone(), MirBlockKind::Ordinary)
                    .expect("fixture block must fit its identity space")
            });

            let storage = builder
                .push_storage(source.clone(), MirStorageKind::Temporary, primary.ty())
                .expect("fixture storage must fit its identity space");

            let report = MirPlace::new(storage, [], primary.ty());
            let route = |target| MirCallReportEdge::new(MirEdge::new(target, []), report.clone());

            work(builder, failed, primary);

            builder.set_terminator(unreachable, source.clone(), MirTerminatorKind::Unreachable);

            builder.set_terminator(
                start,
                source.clone(),
                MirTerminatorKind::CheckCallOutcome {
                    completed: MirEdge::new(unreachable, []),
                    panicked: route(failed),
                    cancelled: route(unreachable),
                    returned_input: None,
                },
            );

            builder.set_terminator(
                failed,
                source,
                MirTerminatorKind::Goto(MirEdge::new(exit, [MirOperand::Move(report.clone())])),
            );

            carried = Some((failed, report));
        });

        let (failed, report) = carried.expect("the fixture adds the failing call");

        (unit, failed, report, primary)
    }

    #[test]
    fn a_failure_writes_its_report_where_the_next_block_expects_it() {
        let (unit, failed, report, primary) = carried_failure(|_, _, _| {});

        let resident = resident_report(&unit, |_| true, |_| false).expect("the panic route propagates one slot");
        let reports = forwarded_reports(&unit, |_| true, Some(&resident));

        assert_eq!(reports.destination(failed), Some(&primary));
        assert!(reports.rests_in(&MirOperand::Move(report), &primary));
    }

    #[test]
    fn a_failure_keeps_its_report_apart_while_later_calls_can_overwrite_it() {
        let (unit, failed, report, primary) = carried_failure(|builder, failed, primary| {
            let source = MirSourceAnchor::from(bray_testing::test_bound_unit(612).key().source());
            let runtime = builder.target().runtime_abi();

            builder
                .push_operation(
                    failed,
                    source,
                    MirOperationKind::AdmitOutgoing {
                        owner: bray_ir::MirOutgoingOwner::Value(primary.ty()),
                        runtime: MirRuntimeReference::new(RuntimeAbiRole::OutgoingAdmission, runtime),
                    },
                    None,
                )
                .expect("fixture operation must fit its identity space");
        });

        let resident = resident_report(&unit, |_| true, |_| false).expect("the panic route propagates one slot");
        let reports = forwarded_reports(&unit, |_| true, Some(&resident));

        assert_eq!(reports.destination(failed), None);
        assert!(!reports.rests_in(&MirOperand::Move(report), &primary));
    }
}
