use hashbrown::{HashMap, HashSet};
use std::collections::BTreeSet;
use std::sync::Arc;

use bray_bound_tree::{BoundOperator, StorageProjection};

use super::super::super::{ExecutionCondition, ExecutionConditionKind as K};
use super::super::interned::Interned;
use super::super::order::{Comparison, Learned};
use super::model::{Compared, Graph, Literal, Node, UNKNOWN};

impl Graph {
    /// Passes truth between a condition and its parts in both directions.
    pub(super) fn update(&mut self, id: usize) {
        let node = Literal { node: id, holds: true };

        match &self.nodes.keys()[id] {
            Node::True | Node::Unknown | Node::Value(_) => {}
            Node::Equal(values, part) => {
                let (values, part) = (values.clone(), *part);

                if let Some(part) = part {
                    match (self.truth[id], self.value(part)) {
                        (_, Some(value)) => self.establish(if value {
                            node
                        } else {
                            !node
                        }),
                        (Some(value), None) => self.establish(if value {
                            part
                        } else {
                            !part
                        }),
                        (None, None) => {}
                    }
                }

                self.exclude_other_presence(id, &values);

                if self.truth[id] == Some(true) {
                    self.replace(&values);
                    self.establish_parts(&values);
                }
            }
            Node::Comparison(_) => self.compared = false,
            Node::Variant(variant, value) => {
                let others = self
                    .nodes
                    .keys()
                    .iter()
                    .enumerate()
                    .filter(
                        |(_, node)| matches!(node, Node::Variant(other, others) if other != variant && others == value),
                    )
                    .map(|(id, _)| id)
                    .collect::<Vec<_>>();

                if others.iter().any(|other| self.truth[*other] == Some(true)) {
                    self.establish(!node);
                }

                if self.truth[id] == Some(true) {
                    for other in others {
                        self.establish(Literal { node: other, holds: false });
                    }
                } else if self.truth[id] == Some(false) {
                    self.establish_last_variant(id);
                }
            }
            Node::Trusted(_, part) => {
                if self.truth[id] == Some(true) && !self.assumed {
                    self.establish(*part);
                }
            }
            Node::Entry(_, part) => match self.value(*part) {
                Some(value) if !self.assumed => self.establish(if value {
                    node
                } else {
                    !node
                }),
                _ => {}
            },
            Node::Same([left, right]) => {
                let (left, right) = (*left, *right);

                match (self.truth[id], self.value(left), self.value(right)) {
                    (_, Some(left), Some(right)) => self.establish(if left == right {
                        node
                    } else {
                        !node
                    }),
                    (Some(same), Some(left), None) => self.establish(if same == left {
                        right
                    } else {
                        !right
                    }),
                    (Some(same), None, Some(right)) => self.establish(if same == right {
                        left
                    } else {
                        !left
                    }),
                    _ => {}
                }
            }
            Node::All(parts) => {
                if parts.iter().any(|part| self.value(*part) == Some(false)) {
                    return self.establish(!node);
                }

                let mut open = parts
                    .iter()
                    .copied()
                    .filter(|part| self.value(*part).is_none())
                    .collect::<Vec<_>>();

                open.dedup();

                match (self.truth[id], open.as_slice()) {
                    (_, []) => self.establish(node),
                    (Some(true), _) => {
                        for part in open {
                            self.establish(part);
                        }
                    }
                    (Some(false), [last]) => self.establish(!*last),
                    _ => {}
                }
            }
        }
    }

    /// A union value has exactly one of its variants, so it has the last one that is left.
    fn establish_last_variant(&mut self, ruled_out: usize) {
        let Node::Variant(variant, value) = self.nodes.keys()[ruled_out].clone() else {
            unreachable!("only a variant is ruled out");
        };

        let Some(variants) = self.types.variants.get(&variant).map(Arc::clone) else {
            return;
        };

        let mut open = variants.iter().filter(|variant| {
            !self.nodes.keys().iter().zip(&self.truth).any(|(node, truth)| {
                *truth == Some(false) && matches!(node, Node::Variant(other, of) if other == *variant && *of == value)
            })
        });

        match (open.next().copied(), open.next()) {
            (Some(last), None) => {
                let last = self.add(Node::Variant(last, value));

                self.establish(last);
            }
            (None, _) => self.contradiction = true,
            _ => {}
        }
    }

    /// A nullable value that equals a present one isn't absent, and the other way around.
    fn exclude_other_presence(&mut self, id: usize, values: &[ExecutionCondition; 2]) {
        let Some((value, present)) = equal_presence(values) else {
            return;
        };

        let others = self
            .nodes
            .keys()
            .iter()
            .enumerate()
            .filter(
                |(_, node)| matches!(node, Node::Equal(others, _) if equal_presence(others) == Some((value, !present))),
            )
            .map(|(id, _)| id)
            .collect::<Vec<_>>();

        if others.iter().any(|other| self.truth[*other] == Some(true)) {
            self.establish(Literal { node: id, holds: false });
        }

        if self.truth[id] == Some(true) {
            for other in others {
                self.establish(Literal { node: other, holds: false });
            }
        }
    }

    /// Equal values have equal parts.
    fn establish_parts(&mut self, [left, right]: &[ExecutionCondition; 2]) {
        for (value, other) in [(left, right), (right, left)] {
            let parts = match other.computed_value().kind() {
                K::Constructed(_, parts) => Arc::clone(parts),
                K::Present(payload) => Arc::new([(StorageProjection::NullableValue, payload.clone())]),
                _ => continue,
            };

            for (part, contents) in parts.iter() {
                let same = ExecutionCondition::value_alias(value.clone().project(*part), contents.clone());
                let same = self.literal(&same);

                self.establish(same);
            }
        }
    }

    /// Adds that values with different numbers or booleans in the same part are different, for the parts that a goal
    /// speaks of. Paths that meet with different values say only that the value is one of them, and this rules them out.
    ///
    /// The parts of a value lead to parts of the values that it may equal, and so on, but never through one value twice. A
    /// slice that may equal another one or its rest would otherwise lead to ever later elements.
    pub(super) fn relate_parts(&mut self, goal: &ExecutionCondition) {
        let mut pending = goal
            .observations()
            .filter(|part| matches!(part.kind(), K::Projection(..)))
            .filter(|part| self.types.is_integer(part) || self.types.is_boolean(part))
            // The parts wait together with the owned ones that they lead to.
            .map(|part| (part.clone(), Vec::new()))
            .collect::<Vec<_>>();

        let mut related = pending.iter().map(|(part, _)| part.clone()).collect::<HashSet<_>>();

        while let Some((part, passed)) = pending.pop() {
            for (owner, equal, other) in self.parts_of_possible_values(&part) {
                if passed.contains(&owner) {
                    continue;
                }

                let same = self.equal(&part, &other);
                let rule = self.any([!equal, same]);

                self.establish(rule);

                if related.insert(other.clone()) {
                    // Every part that this one leads to needs the values on its own way.
                    let passed = passed.iter().cloned().chain([owner]).collect();

                    pending.push((other, passed));
                }
            }
        }
    }

    /// Returns the values that a part of a value has when that value is one that it may equal, each after the value and the
    /// condition that it equals the other one.
    fn parts_of_possible_values(
        &self,
        part: &ExecutionCondition,
    ) -> Vec<(ExecutionCondition, Literal, ExecutionCondition)> {
        let mut found = Vec::new();
        let mut fields = Vec::new();
        let mut owner = part;

        while let K::Projection(field, value) = owner.kind() {
            fields.push(*field);
            owner = value;

            for index in self.uses.get(owner).into_iter().flatten() {
                let equal = self.literals[*index];

                // A program that often reads the same value has many facts about it, so this comes first.
                if self.value(equal).is_some() {
                    continue;
                }

                let K::ValueAlias(left, right) = self.conditions.keys()[*index].kind() else {
                    continue;
                };

                let other = if left == owner {
                    right
                } else if right == owner {
                    left
                } else {
                    continue;
                };

                let other = fields.iter().rev().fold(other.clone(), |value, field| value.project(*field));

                found.push((owner.clone(), equal, other));
            }
        }

        found
    }

    /// Adds everything that follows, until nothing new follows.
    pub(super) fn conclude(&mut self) {
        self.propagate();

        while !self.compared && !self.contradiction {
            self.compare_new();
            self.propagate();
        }
    }

    /// Adds everything that follows without comparing integers.
    pub(super) fn propagate(&mut self) {
        loop {
            while let Some(id) = self.trail.get(self.next).copied() {
                if self.contradiction {
                    return;
                }

                self.next += 1;
                self.update(id);

                for index in 0..self.parents[id].len() {
                    self.update(self.parents[id][index]);
                }
            }

            if self.contradiction {
                return;
            }

            let Some(condition) = self.outdated.pop() else {
                return;
            };

            self.rewrite(condition);
        }
    }

    /// Decides comparisons from the known ones, and finds the arguments that equal each other. Only looks at what the
    /// facts since the last time can have changed.
    fn compare_new(&mut self) {
        self.compared = true;

        if self.comparisons == 0 {
            return;
        }

        let mut seen = self.seen;
        let mut learned = self.learn_new();

        if learned == Learned::Outdated {
            while !self.steps.is_empty() {
                self.forget_step();
            }

            seen = self.seen;
            learned = self.learn_new();
        }

        if learned != Learned::Possible {
            self.forget_step();
            self.contradiction = true;

            return;
        }

        self.compared = true;

        // A fact about a value that many others depend on says something about each of them, but there are often only a few
        // open questions.
        let affected = self.limits.affected(self.undecided.len() + self.arguments.len());

        let mut decided = Vec::new();

        for id in self.comparisons_to_decide(seen.nodes, affected.as_ref()) {
            if let Some(holds) = self.limits.truth(comparison_of(&self.nodes, id)) {
                decided.push(Literal { node: id, holds });
            }
        }

        let equal = self.equal_arguments(seen.arguments, affected.as_ref());

        for literal in decided {
            self.establish(literal);
        }

        for values in equal {
            self.replace(&values);
        }
    }

    /// Returns the undecided comparisons from the node `new` on, and those that the last facts can have decided. These
    /// have one of the affected sums, if they are known.
    fn comparisons_to_decide(&self, new: usize, affected: Option<&HashSet<usize>>) -> BTreeSet<usize> {
        let mut comparisons = self.undecided.range(new..).copied().collect::<BTreeSet<_>>();

        if let Some(affected) = affected {
            let older = affected.iter().filter_map(|sum| self.comparisons_of.get(*sum)).flatten();

            comparisons.extend(older.filter(|id| self.truth[**id].is_none()));
        } else {
            let sides = |id: &usize| comparison_of(&self.nodes, *id).sides();

            comparisons.extend(
                self.undecided
                    .range(..new)
                    .filter(|id| sides(id).into_iter().any(|sum| self.limits.is_affected(sum))),
            );
        }

        comparisons
    }

    /// Gives the limits everything that they haven't taken into account.
    fn learn_new(&mut self) -> Learned {
        let seen = self.seen;

        self.steps.push((seen, self.limits.mark()));

        self.seen = Compared {
            trail: self.trail.len(),
            nodes: self.nodes.len(),
            arguments: self.arguments.len(),
            sums: self.terms.sums.len(),
        };

        let facts = self.trail[seen.trail..].iter().filter_map(|id| match &self.nodes.keys()[*id] {
            Node::Comparison(comparison) => Some((comparison, self.truth[*id]?)),
            _ => None,
        });

        self.limits.learn(&self.terms, facts)
    }

    /// Finds the arguments from `new` on, and those that the last facts can have changed, that equal another one.
    fn equal_arguments(
        &mut self,
        new: usize,
        affected: Option<&HashSet<usize>>,
    ) -> Vec<[ExecutionCondition; 2]> {
        let arguments = self.arguments.keys();

        let mut changed = match affected {
            Some(affected) => affected
                .iter()
                .filter_map(|sum| self.arguments_with.get(*sum))
                .flatten()
                .copied()
                .collect::<HashSet<_>>(),
            None => (0..new).collect(),
        };

        let limits = &mut self.limits;

        changed.retain(|id| limits.may_meet(&arguments[*id].1));
        changed.extend(new..arguments.len());

        if changed.is_empty() {
            return Vec::new();
        }

        let places = changed
            .iter()
            .map(|id| limits.meeting_term(&arguments[*id].1))
            .collect::<HashSet<_>>();

        let sums = places.iter().map(|place| place.sum).collect::<HashSet<_>>();

        let mut equal = Vec::new();
        let mut meeting = HashMap::<_, Vec<&(ExecutionCondition, _)>>::new();

        for argument in arguments {
            let (value, term) = argument;

            // Only integers with a single value meet at the sum 0.
            if !sums.contains(&limits.root(term.sum)) && !sums.contains(&0) {
                continue;
            }

            let place = limits.meeting_term(term);

            if !places.contains(&place) {
                continue;
            }

            let others = meeting.entry(place).or_default();

            match others.iter().find(|(_, other)| limits.equal(term, other)) {
                Some((other, _)) if value != other => equal.push([value.clone(), other.clone()]),
                Some(_) => {}
                None => others.push(argument),
            }
        }

        equal
    }

    /// Lets the simpler of two equal values stand for both.
    fn replace(&mut self, values: &[ExecutionCondition; 2]) {
        let [left, right] = values.each_ref().map(|value| {
            let mut value = value;

            while let Some(simpler) = self.replacements.get(value) {
                value = simpler;
            }

            value.clone()
        });

        // A literal says more than a name does.
        let complexity = |value: &ExecutionCondition| (value.depth(), !matches!(value.kind(), K::Literal(_)));

        let (simpler, value) = match complexity(&left).cmp(&complexity(&right)).then_with(|| left.cmp(&right)) {
            std::cmp::Ordering::Less => (left, right),
            std::cmp::Ordering::Greater => (right, left),
            std::cmp::Ordering::Equal => return,
        };

        self.outdated.extend(self.uses.get(&value).into_iter().flatten());
        self.replacements.insert(value.clone(), simpler);
        self.replaced.push(value);
    }

    /// Connects a condition with the one that has the simplest equal values.
    fn rewrite(&mut self, index: usize) {
        let condition = &self.conditions.keys()[index];

        // The parts of a formula are conditions of their own.
        if matches!(
            condition.kind(),
            K::Operation(
                BoundOperator::LogicalNot | BoundOperator::LogicalAnd | BoundOperator::LogicalOr,
                _
            )
        ) {
            return;
        }

        let rewritten = self.rewritten(condition);

        // Calls with equal arguments have equal results, and equal values have equal parts. An integer comparison keeps the
        // parts that it compares, so every part needs this equality, not only one that has a simpler value already.
        // Otherwise which of two equal values stands for both would decide what follows.
        let is_part = |value: &ExecutionCondition| matches!(value.kind(), K::Projection(..) | K::Descriptor(..));

        let same = condition
            .observations()
            .filter(|value| is_same_call(value, value) || is_part(value))
            .filter_map(|value| {
                let rewritten = value.map_children(|part| part.with_equalities(&self.replacements));

                (rewritten != *value).then(|| ExecutionCondition::value_alias(value.clone(), rewritten))
            })
            .collect::<Vec<_>>();

        for same in same {
            let same = self.literal(&same);

            self.establish(same);
        }

        let (literal, rewritten) = (self.literals[index], self.literal(&rewritten));

        if literal == rewritten || [literal, rewritten].contains(&UNKNOWN) {
            return;
        }

        let same = match self.value(literal) {
            Some(holds) => {
                if holds {
                    rewritten
                } else {
                    !rewritten
                }
            }
            None => self.add(Node::Same([literal, rewritten])),
        };

        self.establish(same);
    }
}

fn comparison_of(nodes: &Interned<Node>, node: usize) -> &Comparison {
    let Node::Comparison(comparison) = &nodes.keys()[node] else {
        unreachable!("only comparisons are decided from limits");
    };

    comparison
}

/// Whether two calls or operations differ at most in their operands, or two elements of one sequence in their index.
pub(super) fn is_same_call(left: &ExecutionCondition, right: &ExecutionCondition) -> bool {
    match (left.kind(), right.kind()) {
        (K::Predicate(left, ..), K::Predicate(right, ..)) => left == right,
        (K::Call(left, ..), K::Call(right, ..)) => left == right,
        (K::Element(left, _), K::Element(right, _)) => left == right,
        (K::Operation(left, _), K::Operation(right, _)) => {
            left == right
                && super::super::types::is_arithmetic(*left)
                && !matches!(left, BoundOperator::Add | BoundOperator::Subtract)
        }
        _ => false,
    }
}

/// Returns a value that equals another one, and whether that other one is present.
fn equal_presence([left, right]: &[ExecutionCondition; 2]) -> Option<(&ExecutionCondition, bool)> {
    match (left.known_presence(), right.known_presence()) {
        (None, Some(present)) => Some((left, present)),
        (Some(present), None) => Some((right, present)),
        _ => None,
    }
}
