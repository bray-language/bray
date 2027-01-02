use hashbrown::{HashMap, HashSet};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use bray_bound_tree::{BoundOperator, StorageProjection};
use bray_ir::MirBlockId;
use bray_symbols::{SemanticValueStoreError, UnionVariantSymbolId};

use super::find::{BodyPremises, Fact, KnownFacts};
use super::paths::{MetValues, equal_names, not};
use crate::execution_guarantees::Facts;
use crate::flow::dataflow::BodyLocation;
use crate::flow::facts::block_index;
use crate::flow::terms::{BodyValueName, MetEdge};
use crate::{ExecutionCondition, ExecutionConditionKind};

/// What holds at each block where paths meet, because every path establishes it.
pub(super) type KeptFacts = BTreeMap<usize, Vec<Fact>>;

/// A block where paths meet.
pub(super) struct Merge {
    pub(super) block: MirBlockId,
    pub(super) edges: Rc<[MetEdge]>,
    pub(super) starts_loop: bool,
}

impl BodyPremises<'_> {
    /// Finds the facts of some blocks again with what their merges keep, to prove conditions that `known` doesn't prove.
    /// `blocks` has every block that leads to one of them, in order. Nothing else matters to what is known there.
    ///
    /// A merge keeps a condition that every path to it establishes, whatever each path knows about it. For the start of
    /// a loop, those are the entry and, where the condition held at the start, every path back. The search assumes every
    /// candidate at first. It drops those that some path doesn't establish until the rest establish each other.
    ///
    /// What a merge needs of a path is a goal for the merges before it, so a value that comes out of nested branches
    /// keeps what each of them establishes. The merges after the loop starts go from the last to the first.
    ///
    /// With `bounds`, the search also tries how the integers that change in a loop compare to what they were before it.
    /// With `wanted`, it ends as soon as the merges can't help to decide any of these conditions at their locations.
    pub(in crate::flow) fn find_with_merges(
        &self,
        blocks: &[MirBlockId],
        known: KnownFacts,
        goals: &[ExecutionCondition],
        bounds: bool,
        wanted: Option<&[(BodyLocation, &ExecutionCondition)]>,
    ) -> Result<KnownFacts, SemanticValueStoreError> {
        let merges = blocks
            .iter()
            .filter(|block| self.facts.entry_count(**block) > 1)
            .filter_map(|block| {
                Some(Merge {
                    block: *block,
                    edges: self.met_edges(*block)?,
                    starts_loop: self.starts_loop(*block),
                })
            })
            .collect::<Vec<_>>();

        // Each part of a goal can need something else from a merge.
        let mut goals = goals
            .iter()
            .flat_map(ExecutionCondition::conjuncts)
            .cloned()
            .collect::<Vec<_>>();

        let mut bounds = if bounds {
            self.integer_bounds(&known, &merges, &goals)
        } else {
            HashMap::new()
        };

        // The results of expressions that paths meet with, which a value on a path to a later merge can be. A variable
        // keeps its own name at each merge, and what a merge keeps for it comes from the goals already.
        let met = merges
            .iter()
            .flat_map(|merge| merge.edges.iter().flat_map(|(_, values)| values.iter().map(|(name, _)| name)))
            .filter(|name| matches!(name.kind(), ExecutionConditionKind::BodyValue(BodyValueName::Value(_), _)))
            .cloned()
            .collect::<HashSet<_>>();

        let mut kept = KeptFacts::new();
        let mut tried = HashMap::new();

        // What holds where a loop starts is also what the merges inside the loop have to keep.
        let (loops, others) = merges.iter().partition::<Vec<_>, _>(|merge| merge.starts_loop);

        // A merge that drops a candidate comes before those that needed it, except around a loop.
        let in_order = others.iter().chain(loops.iter().rev()).copied().collect::<Vec<_>>();

        for merge in loops.into_iter().chain(others.into_iter().rev()) {
            let mut candidates = Candidates::default();

            for goal in &goals {
                self.add_goal(merge, goal, &mut candidates);
            }

            goals.extend(on_edges(merge, &candidates.facts, &met));

            if merge.starts_loop {
                self.add_entry_facts(&known, merge, &mut candidates);

                for bound in bounds.remove(&merge.block).into_iter().flatten() {
                    self.add_candidate(merge, bound, true, &mut candidates);
                }

                for (fact, _) in candidates.facts.iter().filter(|(_, holds)| *holds) {
                    goals.push(fact.clone());

                    // What the loop says about each element, the merges inside of it establish for the one of the round.
                    goals.extend(
                        merge
                            .edges
                            .iter()
                            .filter_map(|(_, values)| on_edge(fact, values.iter()).of_round(fact)),
                    );
                }
            }

            if !candidates.facts.is_empty() {
                kept.insert(block_index(merge.block), candidates.facts);
                tried.insert(merge.block, candidates.seen);
            }
        }

        let mut found = None;

        // The merges keep less in each round, so what can't help now never does.
        while !kept.is_empty() && wanted.is_none_or(|wanted| self.can_decide(&known, &kept, wanted)) {
            let mut now = self.find_keeping(blocks, &kept, Some(found.as_ref().unwrap_or(&known)), None)?;

            let mut dropped = false;

            for merge in &in_order {
                let Some(candidates) = kept.get_mut(&block_index(merge.block)) else {
                    continue;
                };

                let mut established = vec![true; candidates.len()];

                // One edge after the other, because the solver has to learn the facts of an edge anew each time that a
                // question about another edge comes in between. A loop establishes most candidates on the entry, so the
                // ways back come first.
                for (from, values) in merge.edges.iter().rev() {
                    let mut facts = self.after_edge(&now, *from, merge.block);

                    for (established, candidate) in established.iter_mut().zip(&*candidates) {
                        *established = *established && self.holds_on_edge(&mut facts, merge, values, candidate);
                    }
                }

                let mut established = established.into_iter();

                let failing = candidates
                    .extract_if(.., |_| established.next() == Some(false))
                    .collect::<Vec<_>>();

                // What needed one of these fails in this round already.
                now.blocks[block_index(merge.block)]
                    .start
                    .retain(|fact| !failing.contains(fact));

                dropped |= !failing.is_empty();

                let tried = tried.get_mut(&merge.block).expect("a merge with candidates has tried them");

                candidates.extend(still_equal(&failing, tried));
            }

            if !dropped {
                return Ok(now);
            }

            kept.retain(|_, candidates| !candidates.is_empty());
            found = Some(now);
        }

        Ok(known)
    }

    /// Whether what the merges may keep would decide one of these conditions at its location.
    fn can_decide(&self, known: &KnownFacts, kept: &KeptFacts, wanted: &[(BodyLocation, &ExecutionCondition)]) -> bool {
        wanted.iter().any(|(location, condition)| {
            let block = self.facts.block(*location);
            let mut facts = self.at(known, *location);

            // The solver knows the facts of the location already, so what the merges keep comes after them.
            for merge in self.facts.order() {
                if let Some(kept) = kept.get(&block_index(*merge))
                    && self.facts.dominates(*merge, block)
                {
                    kept.iter().for_each(|fact| self.add(&mut facts, fact));
                }
            }

            // No round reaches a place whose facts contradict each other, but a later one with fewer facts can.
            self.decide(&mut facts, condition).is_some() || facts.contradict(&self.groups)
        })
    }

    /// Whether an edge into a merge establishes a condition over the names that paths meet with there. What a loop says
    /// about each element that it visited needs what the end of a round establishes for the element of that round.
    fn holds_on_edge(&self, facts: &mut Facts, merge: &Merge, values: &MetValues, (at_start, holds): &Fact) -> bool {
        let condition = on_edge(at_start, values.iter());

        if condition.contains_unknown() {
            return false;
        }

        if self.decide(facts, &condition) == Some(*holds) || facts.contradict(&self.groups) {
            return true;
        }

        let of_round = (merge.starts_loop && *holds).then(|| condition.of_round(at_start)).flatten();

        of_round.is_some_and(|of_round| {
            self.prove(facts, &of_round) && facts.add(&(of_round, true)) && self.prove(facts, &condition)
        })
    }

    /// Adds what the body has to prove, as it is and for the values that changed variables have at a merge. A goal about
    /// the payload of a union value also holds where the value has another variant, as long as it holds where the value
    /// has that variant.
    fn add_goal(&self, merge: &Merge, goal: &ExecutionCondition, candidates: &mut Candidates) {
        let goals = std::iter::once(goal.clone()).chain(merge.edges.iter().map(|(_, values)| at_merge(goal, values)));

        for goal in goals.collect::<Vec<_>>() {
            for (variant, owner) in payload_owners(&goal) {
                let other = not(owner.matches_variant(variant));

                self.add_candidate(
                    merge,
                    ExecutionCondition::operation(BoundOperator::LogicalOr, vec![other, goal.clone()]),
                    true,
                    candidates,
                );
            }

            self.add_candidate(merge, goal, true, candidates);
        }
    }

    /// Adds what holds on the entry into a loop, for the values that changed variables have at its start.
    fn add_entry_facts(&self, known: &KnownFacts, merge: &Merge, candidates: &mut Candidates) {
        let position = self.facts.position(merge.block);

        let entries = merge
            .edges
            .iter()
            .filter(|(from, _)| self.facts.position(*from) < position)
            .map(|(_, values)| &**values);

        for (condition, holds) in equal_names(entries.clone()) {
            self.add_candidate(merge, condition, holds, candidates);
        }

        for values in entries {
            self.visit_start_facts(&known.blocks, merge.block, &mut |(condition, holds)| {
                self.add_candidate(merge, at_merge(condition, values), *holds, candidates);

                for value in values {
                    let condition = at_merge(condition, std::slice::from_ref(value));

                    self.add_candidate(merge, condition, *holds, candidates);
                }
            });
        }
    }

    fn add_candidate(&self, merge: &Merge, condition: ExecutionCondition, holds: bool, candidates: &mut Candidates) {
        if self.describes_merge(&condition, merge) && candidates.seen.insert((condition.clone(), holds)) {
            candidates.facts.push((condition, holds));
        }
    }

    /// Whether a condition says something about a value that paths meet with at a merge, and nothing about values that
    /// don't exist there yet.
    fn describes_merge(&self, condition: &ExecutionCondition, merge: &Merge) -> bool {
        fn visit(condition: &ExecutionCondition, name: &mut impl FnMut(&ExecutionCondition) -> bool) -> bool {
            match condition.kind() {
                ExecutionConditionKind::BodyValue(..) => name(condition),
                ExecutionConditionKind::JoinPath(_) | ExecutionConditionKind::Unknown => false,
                _ => condition.children().all(|child| visit(child, name)),
            }
        }

        let mut met = false;

        let exists = visit(condition, &mut |term| {
            if merge
                .edges
                .iter()
                .any(|(_, values)| values.iter().any(|(name, _)| name == term))
            {
                met = true;

                return true;
            }

            self.exists_before(term, merge.block)
        });

        exists && met
    }

    /// Whether a name of the body stands for the same value whenever a block starts.
    pub(super) fn exists_before(&self, term: &ExecutionCondition, block: MirBlockId) -> bool {
        match term.kind() {
            ExecutionConditionKind::BodyValue(BodyValueName::Inside { .. }, _) => false,
            ExecutionConditionKind::BodyValue(name, _) => self
                .terms
                .definition(*name)
                .is_none_or(|definition| definition != block && self.facts.dominates(definition, block)),
            kind => panic!("only the names of a body's values exist in a block, not {kind:?}"),
        }
    }
}

/// The conditions that a merge may keep, in the order in which they were added.
#[derive(Default)]
struct Candidates {
    facts: Vec<Fact>,
    seen: HashSet<Fact>,
}

/// Values that don't equal the first one of their group can still equal each other. Returns a candidate for each of
/// them that the merge hasn't tried yet. What failed once also fails with fewer candidates, and values that all equal
/// each other at first would otherwise bring back the same candidates forever.
fn still_equal(failing: &[Fact], tried: &mut HashSet<Fact>) -> Vec<Fact> {
    let mut groups = BTreeMap::<_, Vec<_>>::new();

    for (condition, _) in failing {
        if let ExecutionConditionKind::ValueAlias(left, right) = condition.kind() {
            groups.entry(left).or_default().push(right);
            groups.entry(right).or_default().push(left);
        }
    }

    let mut equal = Vec::new();

    for values in groups.into_values() {
        let (first, others) = values.split_first().expect("a group has a value");

        for value in others {
            let candidate = (ExecutionCondition::value_alias((*first).clone(), (*value).clone()), true);

            if tried.insert(candidate.clone()) {
                equal.push(candidate);
            }
        }
    }

    equal
}

/// Returns the union values whose payload a condition reads, with the variant that it reads.
fn payload_owners(condition: &ExecutionCondition) -> BTreeSet<(UnionVariantSymbolId, ExecutionCondition)> {
    let mut owners = BTreeSet::new();
    let mut pending = vec![condition];

    while let Some(condition) = pending.pop() {
        if let ExecutionConditionKind::Projection(StorageProjection::ActiveUnionPayloadField { variant, .. }, owner) =
            condition.kind()
        {
            owners.insert((*variant, owner.clone()));
        }

        pending.extend(condition.children());
    }

    owners
}

/// Returns what the conditions that a merge may keep say on the paths that bring a value that another merge met with.
fn on_edges(merge: &Merge, facts: &[Fact], met: &HashSet<ExecutionCondition>) -> Vec<ExecutionCondition> {
    let edges = merge
        .edges
        .iter()
        .map(|(_, values)| values.iter().filter(|(_, value)| met.contains(value)).collect::<Vec<_>>())
        .filter(|values| !values.is_empty())
        .collect::<Vec<_>>();

    facts
        .iter()
        .flat_map(|(condition, _)| {
            edges.iter().filter_map(move |values| {
                let on_edge = on_edge(condition, values.iter().copied());

                (on_edge != *condition && !on_edge.contains_unknown()).then_some(on_edge)
            })
        })
        .collect()
}

/// Returns a condition with the values that an edge brings for the names that paths meet with.
fn on_edge<'values>(
    condition: &ExecutionCondition,
    values: impl Iterator<Item = &'values (ExecutionCondition, ExecutionCondition)> + Clone,
) -> ExecutionCondition {
    replace(condition, &|term| {
        values.clone().find(|(name, _)| name == term).map(|(_, value)| value.clone())
    })
}

/// Returns what one of the values that paths meet with, or a field of one, is on the edge that brings these values.
pub(super) fn value_on_edge(term: &ExecutionCondition, values: &MetValues) -> Option<ExecutionCondition> {
    if let ExecutionConditionKind::Projection(field, owner) = term.kind() {
        return Some(value_on_edge(owner, values)?.project(*field));
    }

    values.iter().find(|(name, _)| name == term).map(|(_, value)| value.clone())
}

/// Returns a condition with the names that a merge gives the variables that the condition speaks of.
pub(super) fn at_merge(condition: &ExecutionCondition, values: &MetValues) -> ExecutionCondition {
    let path = |term: &ExecutionCondition| match term.kind() {
        ExecutionConditionKind::BodyValue(
            BodyValueName::Entry(path) | BodyValueName::Written(_, path) | BodyValueName::Joined(_, path),
            _,
        ) => Some(*path),
        _ => None,
    };

    replace(condition, &|term| {
        // Equal literals need not come from the variable.
        if matches!(
            term.kind(),
            ExecutionConditionKind::Literal(_) | ExecutionConditionKind::Boolean(_)
        ) {
            return None;
        }

        values
            .iter()
            .find(|(name, value)| value == term || path(term).is_some_and(|term| path(name) == Some(term)))
            .map(|(name, _)| name.clone())
    })
}

/// Replaces parts of a condition, from the outside in.
pub(super) fn replace(
    condition: &ExecutionCondition,
    replacement: &impl Fn(&ExecutionCondition) -> Option<ExecutionCondition>,
) -> ExecutionCondition {
    replacement(condition).unwrap_or_else(|| condition.map_children(|child| replace(child, replacement)))
}

#[cfg(test)]
mod tests {
    use hashbrown::HashSet;

    use super::{Fact, still_equal};
    use crate::{ExecutionCondition, ExecutionConditionKind};

    fn equal(left: u32, right: u32) -> Fact {
        let [left, right] = [left, right].map(|name| ExecutionCondition::new(ExecutionConditionKind::JoinPath(name)));

        (ExecutionCondition::value_alias(left, right), true)
    }

    #[test]
    fn values_that_differ_from_the_first_can_still_equal_each_other() {
        let failing = [equal(0, 1), equal(0, 2)];

        assert_eq!(still_equal(&failing, &mut HashSet::from(failing.clone())), [equal(1, 2)]);
    }

    #[test]
    fn equalities_that_failed_are_not_tried_again() {
        let failing = [equal(0, 1), equal(1, 2), equal(0, 2)];

        assert_eq!(still_equal(&failing, &mut HashSet::from(failing.clone())), []);
    }
}
