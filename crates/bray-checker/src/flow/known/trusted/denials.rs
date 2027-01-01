use bray_ir::{MirOperationId, MirOperationKind, MirValue, MirValueOrigin};

use super::copies::{as_value, is_borrowed, is_field};
use super::flow::EvidenceFlow;
use super::kept::body_name;
use super::model::{AssumptionId, HeldValue, Standing, TrustedConditions};
use crate::execution_guarantees::Statement;
use crate::execution_guarantees::parts::part_within;
use crate::flow::cleanup::destructor_call;
use crate::flow::dataflow::BodyLocation;
use crate::flow::dense::DenseIndex;
use crate::flow::facts::block_index;
use crate::flow::known::merges::replace;
use crate::flow::terms::BodyValueName;
use crate::{ExecutionCondition, ExecutionConditionKind};

impl EvidenceFlow<'_, '_> {
    /// Ends the evidence that a call may contradict with what it says about the time after it, or with the values that it
    /// gives to the body, and breaks what types require the same way. The later statement counts, such as that a lock
    /// isn't held anymore. It doesn't matter whether the call completes, because it may have done what it promises before
    /// it failed.
    pub(super) fn end_contradicted(&self, standing: &mut Standing, call: MirOperationId) {
        let conditions = self.conditions;

        let Some(step) = conditions.steps.get(&BodyLocation::Operation(call)) else {
            return;
        };

        if conditions.only_tests(BodyLocation::Operation(call)) {
            return;
        }

        // What the types of the values say is also in `obtained`, with whether the call has to complete first.
        let completed = step
            .completed
            .iter()
            .map(|id| &conditions.evidence[id.index()])
            .filter(|evidence| evidence.by_type.is_none())
            .map(|evidence| (&evidence.condition, false));

        let obtained = step.obtained.iter().map(|obtained| (&obtained.condition, obtained.is_result));

        for (later, is_result) in completed.chain(obtained) {
            let said = Statement::of(later);

            if said.is_empty() {
                continue;
            }

            for (id, names) in &mut standing.evidence {
                if names.is_none() {
                    continue;
                }

                let earlier = Statement::of(&self.conditions.evidence[id.index()].condition);

                // The arguments of evidence are only the names of its values while it still has those names.
                let has_names = self.names_as_established(*id, names);

                if earlier.iter().any(|earlier| {
                    said.iter()
                        .any(|later| conditions.may_contradict((call, is_result), (earlier, has_names, false), later))
                }) {
                    *names = None;
                }
            }

            for (id, assumption) in (0..).map(AssumptionId).zip(&self.conditions.assumptions) {
                let earlier = Statement::of(&assumption.condition);

                if earlier.iter().any(|earlier| {
                    said.iter()
                        .any(|later| conditions.may_contradict((call, is_result), (earlier, true, true), later))
                }) {
                    standing.broken.insert(id);
                }
            }
        }
    }
}

impl TrustedConditions<'_, '_> {
    /// Whether some evidence may say that a trusted predicate is false, so that it can contradict other evidence.
    pub(super) fn deny_predicates(&self) -> bool {
        self.evidence.iter().any(|evidence| {
            let said = Statement::of(&evidence.condition);

            said.iter().any(|statement| statement.denies)
        })
    }

    /// Whether some call of the body may say the opposite of a condition.
    pub(super) fn may_be_denied(&self, condition: &ExecutionCondition) -> bool {
        let said = self
            .steps
            .iter()
            .filter(|(location, _)| !self.only_tests(**location))
            .flat_map(|(_, step)| &step.completed);

        said.into_iter().any(|later| {
            let said = Statement::of(&self.evidence[later.index()].condition);

            self.is_denied_by(condition, &said)
        })
    }

    /// Whether one of some statements may say the opposite of a condition.
    pub(super) fn is_denied_by(&self, condition: &ExecutionCondition, said: &[Statement<'_>]) -> bool {
        let types = self.premises.groups.types();
        let earlier = Statement::of(condition);

        earlier
            .iter()
            .any(|earlier| said.iter().any(|later| earlier.is_opposed_by(later, &types.predicates)))
    }

    /// Whether a location only asks whether a predicate holds, which changes nothing.
    fn only_tests(&self, location: BodyLocation) -> bool {
        match location {
            BodyLocation::Operation(id) => self.premises.tested_predicate(self.premises.operation(id)).is_some(),
            BodyLocation::Terminator(_) => false,
        }
    }

    /// Whether what a call says can be the opposite of an earlier statement. `is_result` tells that the call says it only
    /// once it has completed. `has_names` tells that the earlier statement still has the names of its values, and
    /// `by_type` that the type of a value requires it.
    fn may_contradict(
        &self,
        (call, is_result): (MirOperationId, bool),
        (earlier, has_names, by_type): (&Statement<'_>, bool, bool),
        later: &Statement<'_>,
    ) -> bool {
        let types = self.premises.groups.types();

        if !earlier.is_opposed_by(later, &types.predicates) {
            return false;
        }

        // Different pointers and counts can speak of the same memory, unless two values own it.
        if types.predicates.memory_predicate(earlier.predicate).is_some() {
            return !(has_names && earlier.affirms && later.denies)
                || !matches!((later.arguments, earlier.arguments), ([ended, ..], [kept, ..])
                    if self.have_different_owners(call, ended, (kept, by_type)));
        }

        let held = self.held.after.get(&call).map_or(&[][..], |held| &**held);

        !earlier
            .arguments
            .iter()
            .zip(later.arguments)
            .any(|(earlier, later)| has_names && self.are_different_owners(held, earlier, later))
            && !self.are_different_values((call, is_result), earlier.arguments, later.arguments)
    }

    /// Whether a call ends nothing that a condition says about memory, because the call only ends memory of another value.
    /// `by_type` tells that the type of a value requires the condition.
    pub(super) fn leaves(
        &self,
        call: MirOperationId,
        ended: &ExecutionCondition,
        (condition, by_type): (&ExecutionCondition, bool),
    ) -> bool {
        Statement::of(condition).iter().all(|statement| {
            statement
                .arguments
                .first()
                .is_some_and(|kept| self.have_different_owners(call, ended, (kept, by_type)))
        })
    }

    /// Whether two pointers lead to memory of different values at the start of a call that ends what one of them leads
    /// to. Two values never own the same memory at the same time.
    ///
    /// What the type of a value requires matters only while something can reach the value. So where the call consumes the
    /// value that owns the ended memory, every other requirement is about another value.
    fn have_different_owners(
        &self,
        call: MirOperationId,
        ended: &ExecutionCondition,
        (kept, by_type): (&ExecutionCondition, bool),
    ) -> bool {
        let (Some(ended_after), Some(kept)) = (self.memory_holder(ended), self.memory_holder(kept)) else {
            return false;
        };

        // What the call promises names the value as it is after the call, but the call can only end memory that it got.
        let ended = self.before_call(&ended_after, call);

        let before = self.held_at(BodyLocation::Operation(call));
        let after = self.held.after.get(&call).map_or(&[][..], |held| &**held);

        let is_consumed = || {
            let owns = |holder: &HeldValue| {
                holder.is_whole
                    && part_within(&holder.value, &ended)
                        .is_some_and(|path| self.owns_part(holder.ty, &path) == Some(true))
            };

            let has = |value| after.iter().any(|holder| part_within(&holder.value, value).is_some());

            // The place of a value that ends still has the name that the end of the value gave it.
            before.iter().any(owns)
                && !has(&ended)
                && (self.ends_value(call, &ended_after) || !has(&ended_after))
                && [&ended, &ended_after]
                    .into_iter()
                    .all(|ended| part_within(ended, &kept).is_none())
        };

        by_type && is_consumed() || self.are_different_owners(before, &ended, &kept)
    }

    /// Whether a call is the destructor of a value that has its name from that call, so that nothing can reach the value
    /// afterwards.
    fn ends_value(&self, call: MirOperationId, value: &ExecutionCondition) -> bool {
        let mut whole = value;

        while let ExecutionConditionKind::Projection(_, outer) = whole.kind() {
            whole = outer;
        }

        let Some(BodyValueName::Written(location, path)) = body_name(whole) else {
            return false;
        };

        let unit = self.premises.unit;

        let origin = destructor_call(self.premises.operation(call).kind())
            .and_then(|(_, receiver)| unit.value(receiver))
            .map(MirValue::origin);

        let Some(MirValueOrigin::Operation(borrow)) = origin else {
            return false;
        };

        let MirOperationKind::Borrow { place: receiver, .. } = self.premises.operation(borrow).kind() else {
            return false;
        };

        let paths = self.premises.facts.move_paths();
        let place = paths.place(unit.unit(), path);

        let (storage, projections) = paths.named(receiver.storage(), receiver.projections());

        location == BodyLocation::Operation(call) && place.storage() == storage && place.projections() == &*projections
    }

    /// Returns what a value that is named by a write of a call was before the call, and every other value as it is.
    fn before_call(&self, value: &ExecutionCondition, call: MirOperationId) -> ExecutionCondition {
        let location = BodyLocation::Operation(call);

        let held = |term: &ExecutionCondition| match body_name(term) {
            Some(BodyValueName::Written(written, path)) if written == location => {
                let place = self.premises.facts.move_paths().place(self.premises.unit.unit(), path);

                Some(self.owners.at(location, |terms| terms.place(&place)).without_owners())
            }
            _ => None,
        };

        replace(value, &held)
    }

    /// Whether two arguments are different values that the body owns, so that a condition about one says nothing about
    /// the other. What the body only has a reference to may be the same value under two names.
    fn are_different_owners(
        &self,
        held: &[HeldValue],
        first: &ExecutionCondition,
        second: &ExecutionCondition,
    ) -> bool {
        let places = |argument: &ExecutionCondition| {
            let value = as_value(argument);

            if self.is_copyable(&value) && !is_borrowed(argument) {
                return Vec::new();
            }

            (0..)
                .zip(held)
                .filter_map(|(position, holder): (usize, _)| {
                    let path = part_within(&holder.value, &value)?;

                    Some((position, holder, path))
                })
                .collect::<Vec<_>>()
        };

        let (first, second) = (places(first), places(second));

        let is_owned = |(_, holder, path): &(usize, &HeldValue, Vec<_>)| {
            holder.is_whole && self.owns_part(holder.ty, path) == Some(true)
        };

        !first.is_empty()
            && !second.is_empty()
            && first.iter().chain(&second).all(is_owned)
            && first.iter().all(|(first, _, first_path)| {
                second.iter().all(|(second, _, second_path)| {
                    first != second
                        || first_path
                            .iter()
                            .zip(second_path)
                            .find(|(first, second)| first != second)
                            .is_some_and(|(first, second)| is_field(first) && is_field(second))
                })
            })
    }

    /// Whether one of the plain values that a predicate takes is known to differ, such as the number of a resource.
    fn are_different_values(
        &self,
        (call, is_result): (MirOperationId, bool),
        first: &[ExecutionCondition],
        second: &[ExecutionCondition],
    ) -> bool {
        let is_plain = |argument: &ExecutionCondition| !argument.is_reference() && !is_borrowed(argument);

        let mut plain = first
            .iter()
            .zip(second)
            .filter(|(first, second)| is_plain(first) && is_plain(second))
            .peekable();

        if plain.peek().is_none() {
            return false;
        }

        let mut facts = self.premises.at(self.known(), BodyLocation::Operation(call));

        if is_result {
            let block = self.premises.facts.block(BodyLocation::Operation(call));

            self.known().blocks[block_index(block)]
                .operations
                .iter()
                .filter(|operation| operation.operation == call)
                .flat_map(|operation| operation.holding(true))
                .for_each(|fact| self.premises.add(&mut facts, fact));
        }

        plain.any(|(first, second)| {
            let same = ExecutionCondition::value_alias(first.clone(), second.clone());

            self.premises.decide(&mut facts, &same) == Some(false)
        })
    }
}
