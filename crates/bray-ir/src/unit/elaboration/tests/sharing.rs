use std::collections::BTreeSet;

use bray_symbols::{SymbolId, UnionPayloadFieldSymbolId, UnionVariantSymbolId};

use super::super::apply::MakeEndCalls;
use super::super::{
    MirCleanupPlan, MirCleanupScalars, MirDropFlag, MirEndAction, MirExitCleanup, MirMatchedEnds, MirValueEnd,
    elaborate_cleanup,
};
use super::body::{Body, RETURN, block};
use crate::test_support::test_constant_value;
use crate::{
    MirBlockId, MirBlockKind, MirCleanupEdge, MirCleanupPhase, MirEdge, MirOperand, MirOperationId, MirOperationKind,
    MirPatternPredicate, MirPlace, MirProjectionKind, MirStorageKind, MirTerminatorKind, MirUnit,
};

/// Two ways through a body. The first one ends `later` and `earlier`, the second one only `earlier`.
struct Exits {
    body: Body,
    entry: MirBlockId,
    ways: [MirBlockId; 2],
    candidates: [Vec<MirOperationId>; 2],
    earlier: MirPlace,
    later: MirPlace,
}

const PHASE: MirCleanupPhase = MirCleanupPhase::LifecycleResolution;

fn exits() -> Exits {
    let mut body = Body::new();
    let parameter = body.storage(MirStorageKind::Parameter(0));

    let [earlier, later, sink] = [
        body.storage(MirStorageKind::Local),
        body.storage(MirStorageKind::Local),
        body.storage(MirStorageKind::Temporary),
    ];

    let [entry, first, second] = [body.block(), body.block(), body.block()];

    body.store(entry, &earlier, MirOperand::Copy(parameter.clone()));

    body.end(
        entry,
        MirTerminatorKind::Branch {
            condition: MirOperand::Copy(parameter.clone()),
            then_edge: MirEdge::new(first, []),
            else_edge: MirEdge::new(second, []),
        },
    );

    body.store(first, &later, MirOperand::Copy(parameter.clone()));

    let candidates = [(first, vec![&earlier, &later]), (second, vec![&earlier])].map(|(way, owners)| {
        let [broadcast, ending] = [
            MirBlockKind::CleanupBroadcast,
            MirBlockKind::LifecycleResolution,
        ]
        .map(|kind| body.builder.push_block(body.source.clone(), kind).expect("block fits"));

        body.store(way, &sink, MirOperand::Copy(parameter.clone()));

        body.end(
            way,
            MirTerminatorKind::BeginCleanup(MirCleanupEdge::new(
                MirCleanupPhase::TaskCancellation,
                MirEdge::new(broadcast, []),
            )),
        );

        body.end(
            broadcast,
            MirTerminatorKind::ContinueCleanup(MirCleanupEdge::new(PHASE, MirEdge::new(ending, []))),
        );

        let candidates = owners
            .into_iter()
            .map(|owner| body.candidate(ending, PHASE, owner))
            .collect::<Vec<_>>();

        body.end(ending, RETURN);

        candidates
    });

    Exits {
        body,
        entry,
        ways: [first, second],
        candidates,
        earlier,
        later,
    }
}

impl Exits {
    fn elaborate(
        self,
        flags: impl IntoIterator<Item = MirDropFlag>,
        ends: [Vec<MirValueEnd>; 2],
        end_calls: Option<MakeEndCalls<'_>>,
    ) -> MirUnit {
        let exits = self.candidates.into_iter().zip(ends);

        let plan = MirCleanupPlan::new(exits.map(|(candidates, ends)| MirExitCleanup::new(candidates, ends)), flags);

        let ty = self.body.ty;
        let scalar = MirOperand::Constant { value: test_constant_value(), ty };

        let scalars = MirCleanupScalars {
            flag: self.body.flag_type,
            zero: scalar.clone(),
            one: scalar,
        };

        let unit = self.body.builder.finish(self.entry);
        let capability = bray_mir_construction::MirConstructionCapability::obtain();

        elaborate_cleanup(
            capability,
            &unit,
            &plan,
            &scalars,
            &|_, _, _, _| panic!("no owned target ends here"),
            end_calls,
        )
        .expect("the elaborated body fits")
    }
}

/// Returns the blocks that control can reach from the one a way continues at.
fn after(unit: &MirUnit, way: MirBlockId) -> BTreeSet<MirBlockId> {
    let mut reached = BTreeSet::new();
    let mut pending = vec![way];

    while let Some(next) = pending.pop() {
        block(unit, next).1.for_each_successor(|target| {
            if reached.insert(target) {
                pending.push(target);
            }
        });
    }

    reached
}

/// Returns the places that end in some blocks.
fn ended(unit: &MirUnit, blocks: &BTreeSet<MirBlockId>) -> Vec<MirPlace> {
    blocks
        .iter()
        .flat_map(|id| block(unit, *id).0)
        .filter_map(|operation| match operation {
            MirOperationKind::Cleanup { place, .. } => Some(place),
            _ => None,
        })
        .collect()
}

fn end(place: &MirPlace, flag: Option<usize>) -> MirValueEnd {
    MirValueEnd::new(place.clone(), flag, MirEndAction::Cleanup)
}

#[test]
fn exits_that_end_the_same_values_last_share_the_blocks_of_those_ends() {
    let exits = exits();

    let [first, second] = exits.ways;

    let earlier = exits.earlier.clone();

    let ends = [
        vec![end(&exits.later, None), end(&earlier, None)],
        vec![end(&earlier, None)],
    ];

    let unit = exits.elaborate([], ends, None);

    let [longer, shorter] = [after(&unit, first), after(&unit, second)];

    assert_eq!(ended(&unit, &shorter), std::slice::from_ref(&earlier));
    assert_eq!(ended(&unit, &longer).len(), 2);
    assert_eq!(ended(&unit, &(&longer & &shorter)), [earlier]);
}

#[test]
fn the_flags_of_a_value_that_ends_by_its_parts_clear_before_the_ends_that_exits_share() {
    let exits = exits();

    let [first, second] = exits.ways;

    let (earlier, later) = (exits.earlier.clone(), exits.later.clone());

    let variant = UnionVariantSymbolId::from_symbol_id(SymbolId::new(1));
    let field = UnionPayloadFieldSymbolId::from_symbol_id(SymbolId::new(2));
    let part = later.project(MirProjectionKind::ActiveUnionPayloadField { variant, field }, later.ty());

    let by_parts = MirValueEnd::new(
        later.clone(),
        None,
        MirEndAction::Matched(MirMatchedEnds::new(
            MirPatternPredicate::ActiveUnionVariant(variant),
            [end(&part, None)],
        )),
    );

    let flags = [
        MirDropFlag::new(later.storage(), []),
        MirDropFlag::new(earlier.storage(), []),
    ];

    let unit = exits.elaborate(
        flags,
        [
            vec![by_parts, end(&earlier, Some(1))],
            vec![end(&earlier, Some(1))],
        ],
        None,
    );

    let [longer, shorter] = [after(&unit, first), after(&unit, second)];

    assert_eq!(ended(&unit, &longer), [part, earlier.clone()]);
    assert_eq!(ended(&unit, &(&longer & &shorter)), [earlier]);
}

#[test]
fn each_exit_of_a_body_for_proofs_keeps_its_own_ends() {
    let exits = exits();
    let ways = exits.ways;
    let earlier = exits.earlier.clone();

    let ends = [
        vec![end(&exits.later, None), end(&earlier, None)],
        vec![end(&earlier, None)],
    ];

    let unit = exits.elaborate([], ends, Some(&|_, block, _, _, _| Ok(block)));

    let [longer, shorter] = ways.map(|way| after(&unit, way));

    assert_eq!(ended(&unit, &shorter), [earlier]);
    assert_eq!(ended(&unit, &(&longer & &shorter)), []);
}
