use std::collections::BTreeSet;

use super::partition::PartitionGraph;
use super::{CodegenDefinitionVisibility, CodegenPartitionPolicy, CodegenWork};
use crate::{CodegenInstance, CodegenLinkage};

/// What a unit does with a definition that it contains.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum CodegenPlacement {
    /// The unit emits the definition, and other units can refer to it.
    Shared,
    /// The unit emits the definition if a call to it remains. No other unit refers to it.
    Local,
    /// Another unit emits the definition. The backend only uses this one to optimize its callers.
    Copy,
}

/// Selects the definitions that each unit contains besides its own, and what it does with all of them.
///
/// The backend optimizes each unit before it sees the rest of the program. A helper from another unit is inlined only
/// after that, when its caller has already been optimized around the call.
pub(super) fn unit_placements(
    graph: &PartitionGraph<'_>,
    memberships: &[Vec<usize>],
) -> Vec<Vec<(usize, CodegenPlacement)>> {
    let copied_paths = copied_paths(graph);

    let copies: Vec<_> = memberships
        .iter()
        .map(|members| copied_definitions(graph, &copied_paths, members))
        .collect();

    // The unit whose definitions are the only ones that refer to a definition.
    let mut users = vec![Users::None; graph.instances.len()];

    for (unit, (members, copies)) in memberships.iter().zip(&copies).enumerate() {
        for &user in members.iter().chain(copies) {
            for &(_, definition) in &graph.dependencies[user] {
                users[definition].add(unit);
            }
        }

        for &copy in copies {
            users[copy].add(unit);
        }
    }

    memberships
        .iter()
        .zip(copies)
        .enumerate()
        .map(|(unit, (members, copies))| {
            members
                .iter()
                .map(|&member| {
                    let placement = if users[member] == Users::One(unit) && may_be_local(graph, member) {
                        CodegenPlacement::Local
                    } else {
                        CodegenPlacement::Shared
                    };

                    (member, placement)
                })
                .chain(copies.into_iter().map(|copy| (copy, CodegenPlacement::Copy)))
                .collect()
        })
        .collect()
}

/// Returns the work on the expected path of each definition that units may get copies of.
fn copied_paths(graph: &PartitionGraph<'_>) -> Vec<Option<CodegenWork>> {
    let bound = graph.policy.copied_path_bound();

    graph
        .instances
        .iter()
        .enumerate()
        .map(|(definition, instance)| {
            (bound.units() > 0 && may_be_copied(graph, definition))
                .then(|| CodegenWork::of_expected_path(instance.mir()))
                .filter(|path| *path <= bound)
        })
        .collect()
}

/// Selects the definitions that a unit calls, directly or through other copies, and that it gets its own copy of.
///
/// The backend inlines from the innermost call outwards, and a function that has become large stays a call. So the
/// bound applies to the path of all copies between the unit and a definition together. That also keeps the copies of a
/// unit independent of the size of the program.
fn copied_definitions(
    graph: &PartitionGraph<'_>,
    copied_paths: &[Option<CodegenWork>],
    members: &[usize],
) -> Vec<usize> {
    let bound = graph.policy.copied_path_bound();
    let mut present: BTreeSet<_> = members.iter().copied().collect();
    let mut copies = Vec::new();
    let mut pending = BTreeSet::new();

    let add_callees = |caller: usize, path: CodegenWork, pending: &mut BTreeSet<_>| {
        pending.extend(graph.dependencies[caller].iter().filter_map(|&(_, callee)| {
            let path = path.saturating_add(copied_paths[callee]?);

            (path <= bound).then_some((path, callee))
        }));
    };

    for &member in members {
        add_callees(member, CodegenWork::new(0), &mut pending);
    }

    // The shortest path to a definition comes first, so its callees are reached on their shortest path too.
    while let Some((path, definition)) = pending.pop_first() {
        if present.insert(definition) {
            copies.push(definition);
            add_callees(definition, path, &mut pending);
        }
    }

    copies
}

/// Whether each copy of a definition works in any unit.
fn may_be_copied(graph: &PartitionGraph<'_>, definition: usize) -> bool {
    // Nothing can replace an exported function, so its callers can rely on its body.
    (is_ordinary_function(graph, definition) || is_exported_function(graph, definition))
        && !graph.dependencies[definition]
            .iter()
            .any(|&(kind, target)| graph.needs_same_unit(kind, target))
}

/// Whether nothing but the other definitions of the product can refer to a definition.
fn may_be_local(graph: &PartitionGraph<'_>, definition: usize) -> bool {
    graph.policy.identity() == CodegenPartitionPolicy::NATIVE_OPTIMIZED.identity()
        && !graph.roots.contains(&definition)
        && is_ordinary_function(graph, definition)
}

/// Whether a definition is one function that only this product uses.
fn is_ordinary_function(graph: &PartitionGraph<'_>, definition: usize) -> bool {
    let class = &graph.classes[definition];

    matches!(class.linkage(), CodegenLinkage::Internal | CodegenLinkage::LinkOnce)
        && class.visibility() == CodegenDefinitionVisibility::Product
        && is_one_function(&graph.instances[definition])
}

/// Whether a definition is one function that others can refer to, but not replace.
fn is_exported_function(graph: &PartitionGraph<'_>, definition: usize) -> bool {
    graph.classes[definition].linkage() == CodegenLinkage::Export && is_one_function(&graph.instances[definition])
}

/// A frame has symbols of its own, and the product host refers to the unit that defines a static.
fn is_one_function(instance: &CodegenInstance) -> bool {
    instance.protected_frame_identity().is_none() && !instance.key().template().belongs_to_static()
}

/// The units whose definitions refer to one definition.
#[derive(Clone, Copy, Eq, PartialEq)]
enum Users {
    None,
    One(usize),
    Several,
}

impl Users {
    fn add(&mut self, unit: usize) {
        *self = match *self {
            Self::None => Self::One(unit),
            Self::One(known) if known == unit => Self::One(unit),
            Self::One(_) | Self::Several => Self::Several,
        };
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use bray_ir::{
        MirBlockKind, MirCallReportEdge, MirEdge, MirOperand, MirPlace, MirRuntimeReference, MirSourceAnchor,
        MirStorageKind, MirTerminatorKind, MirUnit, MirUnitBuilder, MirUnitKind,
    };
    use bray_runtime_interface::RuntimeAbiRole;
    use bray_symbols::PackageIdentity;
    use bray_testing::test_mir_unit_with_declaration;

    use super::unit_placements;
    use crate::unit::partition::PartitionGraph;
    use crate::{
        CodegenDefinitionVisibility, CodegenInstance, CodegenInstanceDependency, CodegenInstanceKey, CodegenLinkage,
        CodegenPartitionCompatibility, CodegenPartitionPolicy, CodegenPlacement, CodegenReachabilityBuilder,
        CodegenWork,
    };

    const OPTIMIZED: CodegenPartitionPolicy = CodegenPartitionPolicy::NATIVE_OPTIMIZED;

    #[test]
    fn functions_that_only_their_own_unit_calls_are_local() {
        let callee = instance(1, &[]);
        let caller = instance(2, &[&callee]);
        let units = placements(OPTIMIZED, CodegenLinkage::LinkOnce, &[&caller], &[&[&caller, &callee]]);

        assert_eq!(units[0][callee.key()], CodegenPlacement::Local);
        assert_eq!(units[0][caller.key()], CodegenPlacement::Shared);
    }

    #[test]
    fn small_callees_are_copied_into_the_units_that_call_them() {
        let callee = instance(1, &[]);

        let [caller, sibling] = [2, 3].map(|ordinal| instance(ordinal, &[&callee]));

        let units = placements(
            OPTIMIZED,
            CodegenLinkage::LinkOnce,
            &[&caller, &sibling],
            &[&[&caller, &sibling], &[&callee]],
        );

        assert_eq!(units[0][callee.key()], CodegenPlacement::Copy);
        assert_eq!(units[1][callee.key()], CodegenPlacement::Shared);
    }

    #[test]
    fn optimized_library_units_get_copies_and_keep_their_functions_shared() {
        let callee = instance(1, &[]);
        let caller = instance(2, &[&callee]);

        let units = placements(
            CodegenPartitionPolicy::OPTIMIZED_LIBRARY_PUBLICATION,
            CodegenLinkage::LinkOnce,
            &[&caller],
            &[&[&caller], &[&callee]],
        );

        assert_eq!(units[0][caller.key()], CodegenPlacement::Shared);
        assert_eq!(units[0][callee.key()], CodegenPlacement::Copy);
        assert_eq!(units[1][callee.key()], CodegenPlacement::Shared);
    }

    #[test]
    fn functions_that_a_copy_calls_stay_shared() {
        let inner = instance(1, &[]);
        let copied = instance(2, &[&inner]);

        let [caller, sibling] = [3, 4].map(|ordinal| instance(ordinal, &[&copied]));

        let units = placements(
            OPTIMIZED,
            CodegenLinkage::LinkOnce,
            &[&caller, &sibling],
            &[&[&caller, &sibling], &[&copied, &inner]],
        );

        assert_eq!(units[0][copied.key()], CodegenPlacement::Copy);
        assert_eq!(units[1][inner.key()], CodegenPlacement::Shared);
    }

    #[test]
    fn exported_functions_are_copied_but_never_local() {
        let callee = instance(1, &[]);

        let [caller, sibling] = [2, 3].map(|ordinal| instance(ordinal, &[&callee]));

        let roots = [&caller, &sibling];

        let together = placements(OPTIMIZED, CodegenLinkage::Export, &roots, &[&[&caller, &sibling, &callee]]);
        let apart = placements(OPTIMIZED, CodegenLinkage::Export, &roots, &[&[&caller, &sibling], &[&callee]]);

        assert_eq!(together[0][callee.key()], CodegenPlacement::Shared);
        assert_eq!(apart[0][callee.key()], CodegenPlacement::Copy);
        assert_eq!(apart[1][callee.key()], CodegenPlacement::Shared);
    }

    #[test]
    fn functions_that_another_definition_can_replace_are_not_copied() {
        let callee = instance(1, &[]);
        let caller = instance(2, &[&callee]);

        for linkage in [CodegenLinkage::Fallback, CodegenLinkage::Weak] {
            let units = placements(OPTIMIZED, linkage, &[&caller], &[&[&caller], &[&callee]]);

            assert_eq!(units[0].get(callee.key()), None);
        }
    }

    #[test]
    fn units_that_the_backend_does_not_optimize_share_all_they_contain() {
        let callee = instance(1, &[]);

        let [caller, sibling] = [2, 3].map(|ordinal| instance(ordinal, &[&callee]));

        let roots = [&caller, &sibling];

        for policy in [
            CodegenPartitionPolicy::NATIVE_BALANCED,
            CodegenPartitionPolicy::NATIVE_LIBRARY_PUBLICATION,
        ] {
            let together = placements(policy, CodegenLinkage::LinkOnce, &roots, &[&[&caller, &sibling, &callee]]);
            let apart = placements(policy, CodegenLinkage::LinkOnce, &roots, &[&[&caller, &sibling], &[&callee]]);

            assert_eq!(together[0][callee.key()], CodegenPlacement::Shared);
            assert_eq!(apart[0].get(callee.key()), None);
        }
    }

    #[test]
    fn functions_are_copied_although_they_clean_up_a_lot_after_a_failed_call() {
        let callee = instance_of(call_with_long_cleanup(), &[]);

        assert!(CodegenWork::of_body(callee.mir()) > OPTIMIZED.copied_path_bound());

        let caller = instance(2, &[&callee]);
        let units = placements(OPTIMIZED, CodegenLinkage::LinkOnce, &[&caller], &[&[&caller], &[&callee]]);

        assert_eq!(units[0][callee.key()], CodegenPlacement::Copy);
    }

    #[test]
    fn the_copies_between_a_unit_and_a_function_share_one_bound() {
        let innermost = instance(1, &[]);
        let path = CodegenWork::of_expected_path(innermost.mir()).units();

        let chain = (2..60).fold(vec![innermost], |mut chain, ordinal| {
            let caller = instance(ordinal, &[chain.last().expect("the chain starts with a function")]);

            chain.push(caller);

            chain
        });

        let (caller, callees) = chain.split_last().expect("the chain has functions");
        let others: Vec<_> = callees.iter().collect();
        let units = placements(OPTIMIZED, CodegenLinkage::LinkOnce, &[caller], &[&[caller], &others]);

        let copied: Vec<_> = callees
            .iter()
            .rev()
            .map(|callee| units[0].contains_key(callee.key()))
            .collect();

        let reached = usize::try_from(OPTIMIZED.copied_path_bound().units() / path).expect("the bound is small");

        assert!(copied[..reached].iter().all(|copied| *copied));
        assert!(copied[reached..].iter().all(|copied| !copied));
    }

    #[test]
    fn a_function_is_copied_when_its_shortest_path_fits() {
        let shared = instance(1, &[]);
        let path = CodegenWork::of_expected_path(shared.mir()).units();
        let steps = u32::try_from(OPTIMIZED.copied_path_bound().units() / path).expect("the bound is small");

        let detour = (2..2 + steps).fold(vec![instance(100, &[&shared])], |mut detour, ordinal| {
            let caller = instance(ordinal, &[detour.last().expect("the detour starts with a function")]);

            detour.push(caller);

            detour
        });

        let outermost = detour.last().expect("the detour has functions");
        let caller = instance(200, &[outermost, &shared]);
        let others: Vec<_> = detour.iter().chain([&shared]).collect();
        let units = placements(OPTIMIZED, CodegenLinkage::LinkOnce, &[&caller], &[&[&caller], &others]);

        assert_eq!(units[0][shared.key()], CodegenPlacement::Copy);
    }

    /// Returns a body that returns when its call succeeds, and otherwise runs many blocks before it forwards the panic.
    fn call_with_long_cleanup() -> MirUnit {
        let bound = bray_testing::test_bound_unit(1);
        let source = MirSourceAnchor::from(bound.key().source());
        let target = bray_testing::test_mir_target();
        let runtime = MirRuntimeReference::new(RuntimeAbiRole::PanicPropagation, target.runtime_abi());
        let ty = bray_testing::test_mir_type();

        let mut builder = MirUnitBuilder::for_bound(
            bray_mir_construction::MirConstructionCapability::obtain(),
            bound.identity(),
            MirUnitKind::Synchronous,
            target,
        );

        let [entry, completed, panicked, cancelled] = std::array::from_fn(|_| {
            builder
                .push_block(source.clone(), MirBlockKind::Ordinary)
                .expect("the fixture's blocks fit")
        });

        let storage = builder
            .push_storage(source.clone(), MirStorageKind::Temporary, ty)
            .expect("the fixture's storage fits");

        let report = MirPlace::new(storage, [], ty);
        let failed = |block| MirCallReportEdge::new(MirEdge::new(block, []), report.clone());

        builder.set_terminator(
            entry,
            source.clone(),
            MirTerminatorKind::CheckCallOutcome {
                completed: MirEdge::new(completed, []),
                panicked: failed(panicked),
                cancelled: failed(cancelled),
                returned_input: None,
            },
        );

        builder.set_terminator(completed, source.clone(), MirTerminatorKind::Return { value: None });

        builder.set_terminator(
            cancelled,
            source.clone(),
            MirTerminatorKind::PropagateCancellation { report: MirOperand::Move(report.clone()), runtime },
        );

        let last = (0..10).fold(panicked, |block, _| {
            let next = builder
                .push_block(source.clone(), MirBlockKind::Ordinary)
                .expect("the fixture's blocks fit");

            builder.set_terminator(block, source.clone(), MirTerminatorKind::Goto(MirEdge::new(next, [])));

            next
        });

        builder.set_terminator(
            last,
            source,
            MirTerminatorKind::PropagatePanic { report: MirOperand::Move(report.clone()), runtime },
        );

        builder.finish(entry)
    }

    fn instance(ordinal: u32, callees: &[&CodegenInstance]) -> CodegenInstance {
        instance_of(test_mir_unit_with_declaration(ordinal, ordinal), callees)
    }

    fn instance_of(mir: MirUnit, callees: &[&CodegenInstance]) -> CodegenInstance {
        CodegenInstance::try_new(
            CodegenInstanceKey::non_generic(&mir),
            mir,
            callees
                .iter()
                .map(|callee| CodegenInstanceDependency::definition(callee.key().clone())),
        )
        .unwrap_or_else(|error| panic!("test instance must validate: {error:?}"))
    }

    /// Returns what each of the given units contains and where it places it.
    fn placements(
        policy: CodegenPartitionPolicy,
        linkage: CodegenLinkage,
        roots: &[&CodegenInstance],
        units: &[&[&CodegenInstance]],
    ) -> Vec<BTreeMap<CodegenInstanceKey, CodegenPlacement>> {
        let mut builder = CodegenReachabilityBuilder::try_new(roots.iter().map(|root| root.key().clone()))
            .unwrap_or_else(|error| panic!("test roots must validate: {error:?}"));

        loop {
            let frontier = builder.take_frontier();

            if frontier.is_empty() {
                break;
            }

            for instance in units
                .iter()
                .copied()
                .flatten()
                .filter(|instance| frontier.contains(instance.key()))
            {
                if let Err(error) = builder.push_instance((*instance).clone()) {
                    panic!("test instance must publish: {error:?}");
                }
            }
        }

        let reachability = builder
            .finish()
            .unwrap_or_else(|error| panic!("test graph must close: {error:?}"));

        let package = PackageIdentity::try_new("test.package").unwrap_or_else(|| panic!("test package must be valid"));

        let visibility = if linkage == CodegenLinkage::Export {
            CodegenDefinitionVisibility::Public
        } else {
            CodegenDefinitionVisibility::Product
        };

        let graph = PartitionGraph::try_new(policy, &reachability, |_| {
            Some(CodegenPartitionCompatibility::new(package.clone(), linkage, visibility))
        })
        .unwrap_or_else(|error| panic!("test graph must have its classes: {error:?}"));

        let position = |wanted: &CodegenInstance| {
            graph
                .instances
                .binary_search_by(|instance| instance.key().cmp(wanted.key()))
                .unwrap_or_else(|_| panic!("test instance must be in the graph"))
        };

        let memberships: Vec<_> = units
            .iter()
            .map(|unit| unit.iter().map(|&instance| position(instance)).collect())
            .collect();

        unit_placements(&graph, &memberships)
            .into_iter()
            .map(|unit| {
                unit.into_iter()
                    .map(|(member, placement)| (graph.instances[member].key().clone(), placement))
                    .collect()
            })
            .collect()
    }
}
