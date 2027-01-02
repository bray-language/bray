//! Finds cleanup shields that no shielded operation can observe.

use std::collections::{BTreeMap, BTreeSet};

use bray_base::DisjointSet;
use bray_runtime_interface::RuntimeAbiRole;

use super::reconstruction::Edits;
use crate::{
    MirBlockId, MirCallTarget, MirFrameDescriptor, MirOperation, MirOperationId, MirOperationKind, MirTerminatorKind,
    MirUnit,
};

/// Returns shield entries and exits that can be omitted because every operation they shield
/// runs only cancellation-free functions and local data movement.
///
/// A shield only delays observation of current-run cancellation. When nothing between an entry
/// and its exits can observe cancellation, the shield has no observable effect. Entries and exits
/// form groups through shared exits, and a group is omitted only when every entry qualifies, so
/// the shield depth stays balanced on every path. A frame can also wait inside a shield, so a group
/// remains if a continuation of the frame reaches one of its exits.
pub fn unobservable_shields(
    unit: &MirUnit,
    cancellation_free: impl Fn(MirOperationId) -> bool,
) -> BTreeSet<MirOperationId> {
    let blocks = unit.blocks_with_ids().map(|(id, _)| id).collect::<Vec<_>>();

    unobservable_shields_in(Edits::none(unit), &blocks, cancellation_free)
}

/// Returns the unobservable shields of an edited unit, whose control only reaches `blocks`.
pub(super) fn unobservable_shields_in(
    edits: Edits<'_>,
    blocks: &[MirBlockId],
    cancellation_free: impl Fn(MirOperationId) -> bool,
) -> BTreeSet<MirOperationId> {
    let mut regions = ShieldedRegions {
        edits,
        cancellation_free,
        groups: DisjointSet::new(edits.unit.blocks().len()),
        observing: BTreeSet::new(),
        exits: BTreeMap::new(),
        pending: Vec::new(),
        entered: BTreeSet::new(),
    };

    let mut entries = Vec::new();

    for block in blocks {
        for (position, (id, operation)) in edits.operations(*block).enumerate() {
            if shield_role(operation) == Some(RuntimeAbiRole::CleanupShieldEnter) {
                let entry = regions.groups.add();

                entries.push((id, *block, entry));
                regions.follow(entry, *block, position + 1);
            }
        }
    }

    while let Some(block) = regions.pending.pop() {
        regions.follow(block_member(block), block, 0);
    }

    let continued = continued_exits(edits);
    let ShieldedRegions { mut groups, observing, exits, entered, .. } = regions;

    let mut kept = observing.into_iter().map(|member| groups.find(member)).collect::<BTreeSet<_>>();

    // A loop back into the block of an entry would enter the shield again before leaving it.
    for (_, block, entry) in &entries {
        if entered.contains(block) && groups.find(block_member(*block)) == groups.find(*entry) {
            kept.insert(groups.find(*entry));
        }
    }

    for (exit, member) in &exits {
        if continued.contains(exit) {
            kept.insert(groups.find(*member));
        }
    }

    entries
        .into_iter()
        .map(|(id, _, entry)| (id, entry))
        .chain(exits)
        .filter(|(_, member)| !kept.contains(&groups.find(*member)))
        .map(|(id, _)| id)
        .collect()
}

/// Returns the exits of the shields that a frame can be inside of while it waits, because one of its continuations
/// reaches them without an entry.
fn continued_exits(edits: Edits<'_>) -> BTreeSet<MirOperationId> {
    let mut exits = BTreeSet::new();
    let mut visited = BTreeSet::new();
    let mut pending = Vec::new();

    for state in edits.unit.frame_descriptor().into_iter().flat_map(MirFrameDescriptor::states) {
        pending.extend([
            (state.entry(), false),
            (state.retention().broadcast(), false),
        ]);
    }

    while let Some((block, mut entered)) = pending.pop() {
        if !visited.insert((block, entered)) {
            continue;
        }

        for (id, operation) in edits.operations(block) {
            match shield_role(operation) {
                Some(RuntimeAbiRole::CleanupShieldEnter) => entered = true,
                Some(RuntimeAbiRole::CleanupShieldLeave) => {
                    if !entered {
                        exits.insert(id);
                    }

                    entered = false;
                }
                _ => {}
            }
        }

        edits
            .terminator(block)
            .for_each_successor(|successor| pending.push((successor, entered)));
    }

    exits
}

/// The code inside shields. Members of the groups are the blocks that start inside a shield, each under its index, and the
/// entries. Code that control can go on to from a member is in its group, so every block is only visited once.
struct ShieldedRegions<'unit, F> {
    edits: Edits<'unit>,
    cancellation_free: F,
    groups: DisjointSet,
    /// The members in which something may observe cancellation, or which leave the shield by another route.
    observing: BTreeSet<usize>,
    /// The operations that leave a shield, each with a member that gets there.
    exits: BTreeMap<MirOperationId, usize>,
    /// The blocks to follow.
    pending: Vec<MirBlockId>,
    /// The blocks that start inside a shield.
    entered: BTreeSet<MirBlockId>,
}

impl<F: Fn(MirOperationId) -> bool> ShieldedRegions<'_, F> {
    /// Follows a block from a position inside a shield to the exit or to the blocks after it. Paths continue past
    /// observable steps, so grouping sees each entry that shares an exit.
    fn follow(&mut self, member: usize, block: MirBlockId, position: usize) {
        let mut unobservable = true;

        for (operation, data) in self.edits.operations(block).skip(position) {
            if shield_role(data) == Some(RuntimeAbiRole::CleanupShieldLeave) {
                let first = *self.exits.entry(operation).or_insert(member);

                self.groups.union(first, member);

                if !unobservable {
                    self.observing.insert(member);
                }

                return;
            }

            unobservable &= match data.kind() {
                MirOperationKind::Store { .. }
                | MirOperationKind::Borrow { .. }
                | MirOperationKind::SliceLength(_)
                | MirOperationKind::Unary { .. }
                | MirOperationKind::Binary { .. }
                | MirOperationKind::Elements(_)
                | MirOperationKind::Aggregate(_)
                | MirOperationKind::Construct(_)
                | MirOperationKind::NumericConversion { .. }
                | MirOperationKind::NullableQuery(_)
                | MirOperationKind::PatternProjection { .. }
                | MirOperationKind::SuppressReport { .. }
                | MirOperationKind::ReportPanic { .. }
                | MirOperationKind::PlacePanic { .. }
                | MirOperationKind::AdmitOutgoing { .. }
                | MirOperationKind::DischargeOutgoing { .. } => true,
                MirOperationKind::ReleaseBuffer { .. }
                | MirOperationKind::ReleaseOwnedStorage { .. }
                | MirOperationKind::Destroy { .. }
                | MirOperationKind::Cleanup { .. }
                | MirOperationKind::Call(_) => (self.cancellation_free)(operation),
                _ => false,
            };
        }

        let terminator = self.edits.terminator(block);

        unobservable &= matches!(
            terminator,
            MirTerminatorKind::Goto(_)
                | MirTerminatorKind::Branch { .. }
                | MirTerminatorKind::PatternBranch { .. }
                | MirTerminatorKind::Switch { .. }
                | MirTerminatorKind::BeginCleanup(_)
                | MirTerminatorKind::ContinueCleanup(_)
                // Its call is the last operation of the block.
                | MirTerminatorKind::CheckCallOutcome { .. }
                // A shielded failure route continues into its cleanup without observing cancellation.
                | MirTerminatorKind::Panic { .. }
                | MirTerminatorKind::CancelCurrentRun { .. }
                | MirTerminatorKind::Unreachable
        );

        if !unobservable {
            self.observing.insert(member);
        }

        terminator.for_each_successor(|successor| {
            self.groups.union(member, block_member(successor));

            if self.entered.insert(successor) {
                self.pending.push(successor);
            }
        });
    }
}

fn block_member(block: MirBlockId) -> usize {
    block.to_index().expect("the blocks of a unit fit into memory")
}

fn shield_role(operation: &MirOperation) -> Option<RuntimeAbiRole> {
    let MirOperationKind::Call(call) = operation.kind() else {
        return None;
    };

    match call.target() {
        MirCallTarget::Runtime(runtime) if runtime.is_cleanup_shield() => Some(runtime.role()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use bray_bound_tree::BoundCallResult;
    use bray_runtime_interface::{ProtectedAsyncFrameId, ProtectedFrameAbiVersions, RuntimeAbiRole, RuntimeAbiVersion};

    use super::unobservable_shields;
    use crate::test_support::{test_target, test_type};
    use crate::{
        MirBlockId, MirBlockKind, MirCall, MirCallTarget, MirCleanupPhase, MirEdge, MirFrameDescriptor,
        MirFrameRetention, MirFrameState, MirFrameStateId, MirOperationId, MirOperationKind, MirPlace,
        MirRuntimeReference, MirSourceAnchor, MirStorageKind, MirTerminatorKind, MirUnit, MirUnitBuilder, MirUnitKind,
    };

    struct Fixture {
        builder: MirUnitBuilder,
        source: MirSourceAnchor,
        place: MirPlace,
    }

    const FRAME: ProtectedAsyncFrameId = ProtectedAsyncFrameId::new([7; 32]);

    fn fixture() -> Fixture {
        fixture_of(MirUnitKind::Synchronous)
    }

    fn fixture_of(kind: MirUnitKind) -> Fixture {
        let bound = bray_testing::test_bound_unit(613);
        let source = MirSourceAnchor::from(bound.key().source());
        let target = test_target();

        let mut builder = MirUnitBuilder::for_bound(
            bray_mir_construction::MirConstructionCapability::obtain(),
            bound.identity(),
            kind,
            target,
        );

        let ty = test_type();

        let storage = builder
            .push_storage(source.clone(), MirStorageKind::Temporary, ty)
            .expect("fixture storage must fit its identity space");

        Fixture {
            builder,
            source,
            place: MirPlace::new(storage, [], ty),
        }
    }

    impl Fixture {
        fn block(&mut self) -> MirBlockId {
            self.builder
                .push_block(self.source.clone(), MirBlockKind::Ordinary)
                .expect("fixture block must fit its identity space")
        }

        fn shield(&mut self, block: MirBlockId, role: RuntimeAbiRole) -> MirOperationId {
            let runtime = self.builder.target().runtime_abi();

            self.push(
                block,
                MirOperationKind::Call(Box::new(MirCall::protocol(
                    MirCallTarget::Runtime(MirRuntimeReference::new(role, runtime)),
                    BoundCallResult::Immediate(test_type()),
                    [],
                    [],
                ))),
            )
        }

        fn cleanup(&mut self, block: MirBlockId) -> MirOperationId {
            let place = self.place.clone();

            self.push(
                block,
                MirOperationKind::Cleanup {
                    collection: None,
                    phase: MirCleanupPhase::LifecycleResolution,
                    place,
                },
            )
        }

        fn push(&mut self, block: MirBlockId, operation: MirOperationKind) -> MirOperationId {
            self.builder
                .push_operation(block, self.source.clone(), operation, None)
                .expect("fixture operation must fit its identity space")
                .operation()
        }

        fn end(&mut self, block: MirBlockId, terminator: MirTerminatorKind) {
            self.builder.set_terminator(block, self.source.clone(), terminator);
        }

        fn finish(self, entry: MirBlockId) -> MirUnit {
            self.builder.finish(entry)
        }
    }

    fn returned() -> MirTerminatorKind {
        MirTerminatorKind::Return { value: None }
    }

    /// Shields one cleanup in the entry block and leaves the shield in a joined block.
    fn shielded_cleanup() -> (MirUnit, [MirOperationId; 3]) {
        let mut fixture = fixture();
        let entry = fixture.block();
        let join = fixture.block();

        let enter = fixture.shield(entry, RuntimeAbiRole::CleanupShieldEnter);
        let cleanup = fixture.cleanup(entry);

        fixture.end(entry, MirTerminatorKind::Goto(MirEdge::new(join, [])));

        let leave = fixture.shield(join, RuntimeAbiRole::CleanupShieldLeave);

        fixture.end(join, returned());

        (fixture.finish(entry), [enter, cleanup, leave])
    }

    #[test]
    fn shields_around_cancellation_free_cleanup_are_unobservable() {
        let (unit, [enter, cleanup, leave]) = shielded_cleanup();

        assert_eq!(
            unobservable_shields(&unit, |operation| operation == cleanup),
            BTreeSet::from([enter, leave])
        );
    }

    #[test]
    fn shields_around_cleanup_that_may_cancel_remain() {
        let (unit, _) = shielded_cleanup();

        assert!(unobservable_shields(&unit, |_| false).is_empty());
    }

    #[test]
    fn shields_sharing_an_exit_remain_unless_every_entry_qualifies() {
        let mut fixture = fixture();
        let entry = fixture.block();

        let [first, second, join] = std::array::from_fn(|_| fixture.block());

        let condition = crate::MirOperand::Immediate {
            value: crate::MirImmediateValue::Boolean(true),
            ty: test_type(),
        };

        fixture.end(
            entry,
            MirTerminatorKind::Branch {
                condition,
                then_edge: MirEdge::new(first, []),
                else_edge: MirEdge::new(second, []),
            },
        );

        let mut cleanups = Vec::new();

        for branch in [first, second] {
            fixture.shield(branch, RuntimeAbiRole::CleanupShieldEnter);
            cleanups.push(fixture.cleanup(branch));
            fixture.end(branch, MirTerminatorKind::Goto(MirEdge::new(join, [])));
        }

        fixture.shield(join, RuntimeAbiRole::CleanupShieldLeave);
        fixture.end(join, returned());

        let unit = fixture.finish(entry);

        assert_eq!(unobservable_shields(&unit, |_| true).len(), 3);
        assert!(unobservable_shields(&unit, |operation| operation == cleanups[0]).is_empty());
    }

    #[test]
    fn shields_whose_region_leaves_the_unit_remain() {
        let mut fixture = fixture();
        let entry = fixture.block();

        fixture.shield(entry, RuntimeAbiRole::CleanupShieldEnter);
        fixture.cleanup(entry);
        fixture.end(entry, returned());

        let unit = fixture.finish(entry);

        assert!(unobservable_shields(&unit, |_| true).is_empty());
    }
    #[test]
    fn a_shield_remains_when_a_frame_waits_inside_it() {
        // The frame shields one cleanup and leaves the shield in a joined block, where its cancellation can also go on.
        let shields = |joins: bool| {
            let mut fixture = fixture_of(MirUnitKind::ProtectedAsyncFrame(FRAME));

            let [entry, join, elsewhere] = std::array::from_fn(|_| fixture.block());

            fixture.shield(entry, RuntimeAbiRole::CleanupShieldEnter);
            fixture.cleanup(entry);
            fixture.end(entry, MirTerminatorKind::Goto(MirEdge::new(join, [])));
            fixture.shield(join, RuntimeAbiRole::CleanupShieldLeave);
            fixture.end(join, returned());
            fixture.end(elsewhere, returned());

            let broadcast = if joins {
                join
            } else {
                elsewhere
            };

            let state = MirFrameState::new(MirFrameStateId::new(0), entry, MirFrameRetention::new(broadcast, []));
            let abi = RuntimeAbiVersion::new(1, 0);

            let descriptor = MirFrameDescriptor::new(
                FRAME,
                abi,
                ProtectedFrameAbiVersions::uniform(abi),
                test_type(),
                None,
                [state],
            )
            .expect("a test frame has few states");

            fixture.builder.set_frame_descriptor(descriptor);

            unobservable_shields(&fixture.finish(entry), |_| true).len()
        };

        assert_eq!(shields(false), 2);
        assert_eq!(shields(true), 0);
    }
}
