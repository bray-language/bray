use std::collections::BTreeSet;

use bray_base::repeated_vertices;
use bray_bound_tree::BoundCallResult;
use bray_ir::{MirBlockId, MirCall, MirOperationId, MirOperationKind, MirTerminatorKind, MirUnit, awaited_calls};

/// A call whose callee can become part of the body.
#[derive(Clone, Copy)]
pub(super) struct CallSite<'body> {
    pub(super) operation: MirOperationId,
    pub(super) call: &'body MirCall,
    /// The block of a call that the body runs at most once and does not await.
    pub(super) single: Option<MirBlockId>,
}

/// Returns the calls of a body in the order in which they get room for their callees.
///
/// The awaited ones of a frame come first, because they save the most. Those in a loop come next, because they run more
/// often than the others. `has_loop` tells whether there are any.
pub(super) fn call_sites(body: &MirUnit, has_loop: bool) -> Vec<CallSite<'_>> {
    let repeated = if has_loop {
        repeated_blocks(body)
    } else {
        BTreeSet::new()
    };

    let (mut looping, single) = body
        .blocks_with_ids()
        .flat_map(|(block, content)| content.operations().iter().map(move |operation| (block, *operation)))
        .filter_map(|(block, operation)| {
            let MirOperationKind::Call(call) = body.operation(operation).expect("valid call site").kind() else {
                return None;
            };

            matches!(call.result(), BoundCallResult::Immediate(_)).then(|| CallSite {
                operation,
                call: call.as_ref(),
                single: (!repeated.contains(&block)).then_some(block),
            })
        })
        .partition::<Vec<_>, _>(|site| site.single.is_none());

    looping.extend(single);

    awaited_sites(body).chain(looping).collect()
}

/// Whether a body has a loop that runs again when nothing fails.
pub(super) fn has_loop(body: &MirUnit) -> bool {
    !repeated_blocks(body).is_empty()
}

fn repeated_blocks(body: &MirUnit) -> BTreeSet<MirBlockId> {
    repeated_vertices([body.entry()], |block| expected_successors(body, block))
}

/// Returns the calls whose results a frame awaits.
pub(super) fn awaited_sites(body: &MirUnit) -> impl Iterator<Item = CallSite<'_>> {
    awaited_calls(body).map(|(operation, call)| CallSite { operation, call, single: None })
}

/// Whether a body can return without running one of its blocks when nothing fails.
pub(super) fn can_return_without(body: &MirUnit, avoided: MirBlockId) -> bool {
    let mut seen = BTreeSet::from([avoided]);
    let mut pending = vec![body.entry()];

    while let Some(id) = pending.pop() {
        if !seen.insert(id) {
            continue;
        }

        let block = body.block(id).expect("a MIR edge leads to a block of its unit");

        if matches!(block.terminator().kind(), MirTerminatorKind::Return { .. }) {
            return true;
        }

        pending.extend(expected_successors(body, id));
    }

    false
}

fn expected_successors(body: &MirUnit, block: MirBlockId) -> Vec<MirBlockId> {
    let mut successors = Vec::new();

    body.block(block)
        .expect("a MIR edge leads to a block of its unit")
        .terminator()
        .kind()
        .for_each_expected_successor(|successor| successors.push(successor));

    successors
}

#[cfg(test)]
mod tests {
    use bray_bound_tree::BoundCallResult;
    use bray_ir::{
        MirBlockKind, MirCall, MirCallTarget, MirEdge, MirImmediateValue, MirOperand, MirOperationKind,
        MirRuntimeReference, MirSourceAnchor, MirTerminatorKind, MirUnit, MirUnitBuilder, MirUnitKind,
    };
    use bray_mir_construction::MirConstructionCapability;
    use bray_runtime_interface::RuntimeAbiRole;

    use super::{MirBlockId, call_sites, can_return_without, has_loop};

    /// A function that makes a call, which a branch can avoid, and then another one in each round of a loop.
    fn fixture() -> (MirUnit, [MirBlockId; 4]) {
        let bound = bray_testing::test_bound_unit(613);
        let source = MirSourceAnchor::from(bound.key().source());
        let target = bray_testing::test_mir_target();
        let ty = bray_testing::test_mir_type();
        let runtime = MirRuntimeReference::new(RuntimeAbiRole::PanicPropagation, target.runtime_abi());

        let mut builder = MirUnitBuilder::for_bound(
            MirConstructionCapability::obtain(),
            bound.identity(),
            MirUnitKind::Synchronous,
            target,
        );

        let blocks = std::array::from_fn(|_| {
            builder
                .push_block(source.clone(), MirBlockKind::Ordinary)
                .expect("fixture block must fit its identity space")
        });

        let [entry, avoidable, looping, exit] = blocks;

        for block in [avoidable, looping] {
            let call = MirCall::protocol(MirCallTarget::Runtime(runtime), BoundCallResult::Immediate(ty), [], []);

            builder
                .push_operation(block, source.clone(), MirOperationKind::Call(Box::new(call)), Some(ty))
                .expect("fixture operation must fit its identity space");
        }

        let branch = |then, otherwise| MirTerminatorKind::Branch {
            condition: MirOperand::Immediate { value: MirImmediateValue::Boolean(true), ty },
            then_edge: MirEdge::new(then, []),
            else_edge: MirEdge::new(otherwise, []),
        };

        let terminators = [
            (entry, branch(avoidable, looping)),
            (avoidable, MirTerminatorKind::Goto(MirEdge::new(looping, []))),
            (looping, branch(looping, exit)),
            (exit, MirTerminatorKind::Return { value: None }),
        ];

        for (block, terminator) in terminators {
            builder.set_terminator(block, source.clone(), terminator);
        }

        (builder.finish(entry), blocks)
    }

    #[test]
    fn calls_in_loops_come_first() {
        let (unit, [_, avoidable, ..]) = fixture();

        let blocks = call_sites(&unit, has_loop(&unit))
            .iter()
            .map(|site| site.single)
            .collect::<Vec<_>>();

        assert_eq!(blocks, [None, Some(avoidable)]);
    }

    #[test]
    fn only_a_branch_around_a_block_avoids_it() {
        let (unit, [_, avoidable, looping, _]) = fixture();

        assert!(can_return_without(&unit, avoidable));
        assert!(!can_return_without(&unit, looping));
    }
}
