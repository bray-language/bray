use hashbrown::{HashMap, HashSet};
use std::borrow::Cow;
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use bray_bound_tree::BoundOperator;
use bray_ir::MirBlockId;
use num_bigint::BigInt;

use super::cycles::CalculatedFrom;
use super::find::{BlockFacts, BodyPremises, KnownFacts};
use super::merges::{Merge, at_merge, replace, value_on_edge};
use super::paths::{MetValues, not};
use super::promises::compare;
use crate::execution_guarantees::literal_integer;
use crate::{ExecutionCondition, ExecutionConditionKind};

impl BodyPremises<'_> {
    /// Returns how the integers that change in each loop compare to what they are on the entry into it, and to each other
    /// given their distance there. A loop that only counts up, for example, keeps that the count is at least what it
    /// started with. It also keeps what it established for each element that it visited.
    ///
    /// Only the integers that a goal speaks of matter, and those that the conditions of the loop test.
    pub(super) fn integer_bounds(
        &self,
        known: &KnownFacts,
        merges: &[Merge],
        goals: &[ExecutionCondition],
    ) -> HashMap<MirBlockId, Vec<ExecutionCondition>> {
        let mut bounds = HashMap::<_, Vec<_>>::new();

        if goals.is_empty() {
            return bounds;
        }

        let mut results = CalculatedFrom::default();

        known
            .blocks
            .iter()
            .flat_map(BlockFacts::facts)
            .for_each(|fact| results.add(fact));

        let facts = known.blocks.iter().flat_map(BlockFacts::facts).map(|(condition, _)| condition);

        let met = merges
            .iter()
            .flat_map(|merge| merge.edges.iter().flat_map(|(_, values)| values.iter()));

        let indices = used_as_index(facts.chain(met.map(|(_, value)| value)).chain(goals));

        // What a loop has to establish in each round, a loop inside it can establish.
        let mut goals = Cow::Borrowed(goals);

        for merge in merges.iter().filter(|merge| merge.starts_loop) {
            let position = self.facts.position(merge.block);
            let conditions = self.loop_conditions(merge);
            let ends = self.loop_ends(merge.block).collect::<Vec<_>>();

            for (_, values) in merge.edges.iter().filter(|(from, _)| self.facts.position(*from) < position) {
                let wanted = self.changing_integers(values, &goals, &results);
                let tested = self.changing_integers(values, &conditions, &results);

                let mut counters = self.changing_integers(values, &indices, &results);

                counters.retain(|counter, _| tested.contains_key(counter));

                let indices = element_indices(merges, &counters);
                let rounds = self.round_goals(values, &goals, indices.keys());

                bounds.entry(merge.block).or_default().extend(self.visited_elements(
                    values,
                    &goals,
                    conditions.iter().chain(&rounds),
                    &counters,
                    &indices,
                ));

                goals.to_mut().extend(rounds);

                let steps = wanted
                    .keys()
                    .chain(tested.keys())
                    .map(|name| (name, Steps::of(name, merge, &ends, merges, &results)))
                    .collect::<BTreeMap<_, _>>();

                for (name, value) in wanted.iter().chain(&tested) {
                    // An integer that every round makes larger doesn't stay at most what it was, and the other way
                    // around.
                    let of_entry = [
                        (BoundOperator::LessEqual, Ordering::Greater),
                        (BoundOperator::GreaterEqual, Ordering::Less),
                    ]
                    .into_iter()
                    .filter(|(_, broken_by)| !steps[name].always(*broken_by))
                    .map(|(operator, _)| compare(operator, name.clone(), value.clone()));

                    // The distance to an integer that doesn't count changes in any way.
                    let of_others = tested
                        .iter()
                        // Both bounds of a pair come from its smaller name, unless only one of the two was tested.
                        .filter(|(other, _)| *other != name && (name < *other || !tested.contains_key(name)))
                        .filter(|(other, _)| !steps[name].is_other() && !steps[other].is_other())
                        .flat_map(|(other, held)| self.distance_bounds((name, value), (other, held)));

                    bounds.entry(merge.block).or_default().extend(of_entry.chain(of_others));
                }
            }
        }

        bounds
    }

    /// Returns what one round of a loop has to establish about its element for the goals to hold, where the element can
    /// have any of these indices.
    fn round_goals<'index>(
        &self,
        values: &MetValues,
        goals: &[ExecutionCondition],
        indices: impl Iterator<Item = &'index ExecutionCondition>,
    ) -> Vec<ExecutionCondition> {
        let goals = goals.iter().map(|goal| at_merge(goal, values)).collect::<BTreeSet<_>>();

        indices
            .flat_map(|index| {
                goals.iter().flat_map(|goal| {
                    let ranges = goal.ranges().into_iter().filter_map(|range| range.for_integer(index));

                    ranges.chain(goal.with_index(index))
                })
            })
            .filter(|goal| !goal.contains_unknown())
            .collect()
    }

    /// Returns what the goals and the tests of a loop say about each element that the loop has visited, for the integers
    /// that the loop counts.
    fn visited_elements<'test>(
        &self,
        values: &MetValues,
        goals: &[ExecutionCondition],
        tests: impl Iterator<Item = &'test ExecutionCondition> + Clone,
        counters: &BTreeMap<ExecutionCondition, ExecutionCondition>,
        indices: &BTreeMap<ExecutionCondition, ExecutionCondition>,
    ) -> Vec<ExecutionCondition> {
        let ranges = goals
            .iter()
            .flat_map(ExecutionCondition::ranges)
            .map(|range| at_merge(range, values))
            .collect::<BTreeSet<_>>();

        let mut visited = indices
            .iter()
            .flat_map(|(index, first)| ranges.iter().flat_map(|range| range.visited(index, first)))
            .collect::<Vec<_>>();

        for (counter, first) in counters {
            let Some(ty) = self.groups.types().type_of(counter) else {
                continue;
            };

            visited.extend(
                tests
                    .clone()
                    .flat_map(|test| [test.clone(), not(test.clone())])
                    .filter_map(|test| test.for_visited(counter, first, ty)),
            );
        }

        visited.retain(|condition| !condition.contains_unknown());

        // A loop can also remember in a flag whether each element passed its test.
        let flags = values
            .iter()
            .filter(|(name, _)| self.groups.types().is_boolean(name))
            .flat_map(|(name, first)| match first.kind() {
                ExecutionConditionKind::Boolean(true) => vec![not(name.clone())],
                ExecutionConditionKind::Boolean(false) => vec![name.clone()],
                _ => vec![not(name.clone()), name.clone()],
            });

        let flagged = flags
            .flat_map(|flag| {
                visited.iter().map(move |condition| {
                    ExecutionCondition::operation(BoundOperator::LogicalOr, vec![flag.clone(), condition.clone()])
                })
            })
            .collect::<Vec<_>>();

        visited.extend(flagged);

        visited
    }

    /// Returns the integers that some conditions speak of among the values that an edge brings into a loop and their
    /// fields, with what they are on that edge.
    fn changing_integers(
        &self,
        values: &MetValues,
        conditions: &[ExecutionCondition],
        results: &CalculatedFrom,
    ) -> BTreeMap<ExecutionCondition, ExecutionCondition> {
        let mut integers = BTreeMap::new();

        for condition in conditions {
            for term in at_merge(&results.follow(condition), values).observations() {
                if integers.contains_key(term) || !self.groups.types().is_integer(term) {
                    continue;
                }

                if let Some(value) = value_on_edge(term, values).filter(|value| !value.contains_unknown()) {
                    integers.insert(term.clone(), value);
                }
            }
        }

        integers
    }

    /// Returns that the distance between two integers stays at most, or at least, what it is for these values. Integers
    /// that count together start equal, or at least one of them starts with a constant.
    fn distance_bounds(
        &self,
        (left, left_value): (&ExecutionCondition, &ExecutionCondition),
        (right, right_value): (&ExecutionCondition, &ExecutionCondition),
    ) -> Vec<ExecutionCondition> {
        let type_of = |name| self.groups.types().type_of(name);

        let is_constant = |value: &ExecutionCondition| matches!(value.kind(), ExecutionConditionKind::Literal(_));

        if type_of(left).is_none()
            || type_of(left) != type_of(right)
            || left_value != right_value && !is_constant(left_value) && !is_constant(right_value)
        {
            return Vec::new();
        }

        // An unsigned type has no negative values, so each side adds what the other one starts with.
        let sum = |now: &ExecutionCondition, start: &ExecutionCondition| {
            ExecutionCondition::operation(BoundOperator::Add, vec![now.clone(), start.clone()])
        };

        [BoundOperator::LessEqual, BoundOperator::GreaterEqual]
            .into_iter()
            .map(|operator| compare(operator, sum(left, right_value), sum(right, left_value)))
            .collect()
    }

    /// Returns what the branches in a loop test.
    fn loop_conditions(&self, merge: &Merge) -> Vec<ExecutionCondition> {
        let position = self.facts.position(merge.block);

        let mut pending = merge
            .edges
            .iter()
            .map(|(from, _)| *from)
            .filter(|from| self.facts.position(*from) >= position)
            .collect::<Vec<_>>();

        let mut blocks = BTreeSet::from([merge.block]);
        let mut conditions = Vec::new();

        while let Some(block) = pending.pop() {
            if blocks.insert(block) {
                pending.extend(self.facts.predecessors(block));
            }
        }

        for block in blocks {
            self.block(block).terminator().kind().for_each_successor(|target| {
                conditions.extend(self.edge_facts(block, target).into_iter().map(|(condition, _)| condition));
            });
        }

        conditions
    }
}

/// Returns what some terms use as the index of an element or as a bound of a range.
fn used_as_index<'term>(terms: impl Iterator<Item = &'term ExecutionCondition>) -> Vec<ExecutionCondition> {
    let mut pending = terms.collect::<Vec<_>>();
    let mut seen = HashSet::new();
    let mut indices = BTreeSet::new();

    while let Some(term) = pending.pop() {
        if !seen.insert(term) {
            continue;
        }

        match term.kind() {
            ExecutionConditionKind::Element(_, index)
            | ExecutionConditionKind::Offset { count: index, .. }
            | ExecutionConditionKind::Updated { index, .. } => indices.extend([index]),
            ExecutionConditionKind::Every { start, end, .. } => indices.extend([start, end]),
            ExecutionConditionKind::Slice { start, end, .. } => {
                indices.extend(start.iter().chain(end));
            }
            _ => {}
        }

        pending.extend(term.children());
    }

    indices.into_iter().cloned().collect()
}

/// Returns the indices that the element of a round can have, with what they are in the first round. Those are the
/// `counters` of the loop, and what the body calculates from them to change an element.
fn element_indices(
    merges: &[Merge],
    counters: &BTreeMap<ExecutionCondition, ExecutionCondition>,
) -> BTreeMap<ExecutionCondition, ExecutionCondition> {
    let mut indices = counters.clone();

    let mut pending = merges
        .iter()
        .flat_map(|merge| merge.edges.iter().flat_map(|(_, values)| values.iter().map(|(_, value)| value)))
        .collect::<Vec<_>>();

    while let Some(value) = pending.pop() {
        if let ExecutionConditionKind::Updated { index, .. } = value.kind() {
            let first = replace(index, &|part| counters.get(part).cloned());

            if first != *index {
                indices.entry(index.clone()).or_insert(first);
            }
        }

        pending.extend(value.children());
    }

    indices
}

/// How the rounds of a loop change an integer.
struct Steps(BTreeSet<Step>);

/// What an integer is after a round.
#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
enum Step {
    /// It compares in this way to what it was before the round.
    Constant(Ordering),
    /// The round adds an amount to it or subtracts one from it.
    Amount,
    /// The round calculates it in another way.
    Other,
    /// Nothing says how the round calculates it.
    Unknown,
}

impl Steps {
    /// Returns how the rounds that end in some blocks change an integer that the loop of a merge gives a name.
    fn of(
        name: &ExecutionCondition,
        merge: &Merge,
        ends: &[MirBlockId],
        merges: &[Merge],
        results: &CalculatedFrom,
    ) -> Self {
        let mut steps = BTreeSet::new();
        let mut seen = Vec::new();

        let after_round = merge.edges.iter().filter(|(from, _)| ends.contains(from));
        let mut pending = after_round.map(|(_, values)| value_on_edge(name, values)).collect::<Vec<_>>();

        while let Some(value) = pending.pop() {
            let Some(value) = value else {
                steps.insert(Step::Unknown);

                continue;
            };

            if seen.contains(&value) {
                continue;
            }

            // Each path to a merge inside the loop brings a value of its own.
            let inner = merges.iter().filter(|_| value != *name).find(|inner| {
                inner
                    .edges
                    .iter()
                    .any(|(_, values)| values.iter().any(|(met, _)| *met == value))
            });

            match inner {
                Some(inner) => {
                    pending.extend(inner.edges.iter().map(|(_, values)| value_on_edge(&value, values)));
                    seen.push(value);
                }
                None => {
                    steps.insert(Step::between(name, &results.follow(&value)));
                }
            }
        }

        Self(steps)
    }

    /// Whether every round makes the integer larger, or every round makes it smaller.
    fn always(&self, order: Ordering) -> bool {
        self.0.iter().all(|step| *step == Step::Constant(order))
    }

    /// Whether a round calculates the integer in a way that has nothing to do with counting.
    fn is_other(&self) -> bool {
        self.0.contains(&Step::Other)
    }
}

impl Step {
    fn between(before: &ExecutionCondition, after: &ExecutionCondition) -> Self {
        if after == before {
            return Self::Constant(Ordering::Equal);
        }

        let ExecutionConditionKind::Operation(operator, operands) = after.kind() else {
            return Self::Unknown;
        };

        let (amount, is_added) = match (operator, &**operands) {
            (BoundOperator::Add, [left, amount] | [amount, left]) if left == before => (amount, true),
            (BoundOperator::Subtract, [left, amount]) if left == before => (amount, false),
            (BoundOperator::Add | BoundOperator::Subtract, _) => return Self::Unknown,
            _ => return Self::Other,
        };

        let ExecutionConditionKind::Literal(literal) = amount.kind() else {
            return Self::Amount;
        };

        literal_integer(literal).map_or(Self::Amount, |amount| {
            let order = amount.cmp(&BigInt::ZERO);

            Self::Constant(if is_added {
                order
            } else {
                order.reverse()
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use std::cmp::Ordering;

    use bray_bound_tree::BoundOperator;
    use num_bigint::BigInt;

    use super::super::cycles::CalculatedFrom;
    use super::super::merges::Merge;
    use super::super::promises::integer;
    use super::{Steps, used_as_index};
    use crate::flow::test_support::Body;
    use crate::test_support::error_type;
    use crate::{ExecutionCondition, ExecutionConditionKind};

    fn name(name: u32) -> ExecutionCondition {
        ExecutionCondition::new(ExecutionConditionKind::JoinPath(name))
    }

    fn calculated(operator: BoundOperator, amount: ExecutionCondition) -> ExecutionCondition {
        ExecutionCondition::operation(operator, vec![name(0), amount])
    }

    fn constant(value: u32) -> ExecutionCondition {
        integer(error_type(), BigInt::from(value))
    }

    /// Returns the steps of a loop whose rounds end with one of these values.
    fn steps<const ROUNDS: usize>(after_round: [ExecutionCondition; ROUNDS]) -> Steps {
        let mut body = Body::new();

        let [entry, start, inner] = std::array::from_fn(|_| body.block());

        let met = name(1);

        let merges = [
            Merge {
                block: start,
                edges: [
                    (entry, vec![(name(0), name(2))]),
                    (inner, vec![(name(0), met.clone())]),
                ]
                .into(),
                starts_loop: true,
            },
            Merge {
                block: inner,
                edges: after_round.map(|value| (start, vec![(met.clone(), value)])).into(),
                starts_loop: false,
            },
        ];

        Steps::of(&name(0), &merges[0], &[inner], &merges, &CalculatedFrom::default())
    }

    #[test]
    fn a_loop_counts_only_when_every_path_through_it_does() {
        let up = calculated(BoundOperator::Add, constant(1));
        let down = calculated(BoundOperator::Subtract, constant(1));

        assert!(steps([up.clone(), up.clone()]).always(Ordering::Greater));
        assert!(steps([down.clone()]).always(Ordering::Less));

        for other in [
            down,
            name(0),
            calculated(BoundOperator::Add, constant(0)),
            calculated(BoundOperator::Add, name(3)),
        ] {
            assert!(!steps([up.clone(), other]).always(Ordering::Greater));
        }
    }

    #[test]
    fn only_a_calculation_that_adds_and_subtracts_nothing_is_no_counting() {
        assert!(steps([calculated(BoundOperator::Divide, constant(2))]).is_other());
        assert!(!steps([calculated(BoundOperator::Subtract, name(3))]).is_other());
        assert!(!steps([name(3)]).is_other());
    }

    #[test]
    fn only_what_selects_an_element_is_used_as_an_index() {
        let [values, order, counter, other] = [0, 1, 2, 3].map(name);

        let inner = order.element(counter.clone());
        let selected = ExecutionCondition::value_alias(values.element(inner.clone()), other);

        let indices = used_as_index([&selected].into_iter());

        assert_eq!(indices.len(), 2);
        assert!(indices.contains(&inner) && indices.contains(&counter));
    }
}
