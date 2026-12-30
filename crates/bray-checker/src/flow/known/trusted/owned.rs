//! Tells which of the memory that the types of values require something of belongs to the values themselves.

use std::cell::RefCell;

use bray_bound_tree::BoundOperator;
use bray_symbols::{ConstantTermId, SemanticValueStoreError};
use num_bigint::BigInt;

use super::collect::{ConditionPart, without_trusted};
use super::model::Claim;
use crate::execution_guarantees::{
    Dependence, Facts, OwnerInputs, Reach, TrustedArguments, decode_trusted, only_type_argument,
};
use crate::flow::known::find::BodyPremises;
use crate::flow::known::origins::{Extent, Origins};
use crate::flow::known::promises::{compare, integer};
use crate::flow::terms::BodyTerms;
use crate::{ExecutionCondition, ExecutionConditionKind};

impl BodyPremises<'_> {
    /// Whether what some type requires of its values can stop holding where a storage of the body loses its value. No
    /// storage of the body is memory that a value owns, so only what a type requires of other memory can.
    pub(in crate::flow) fn requires_of_lent_memory(&self) -> Result<bool, SemanticValueStoreError> {
        for (ty, requirement) in self.clauses.types {
            let value = BodyTerms::any_value(*ty);

            for condition in requirement.known_trusted() {
                for part in self.trusted_required_of(condition, &value)? {
                    if self.speaks_of_lent_memory(&value, &part) {
                        return Ok(true);
                    }
                }
            }
        }

        Ok(false)
    }

    /// Whether a condition that the type of a value requires of it says what memory holds that the value doesn't own.
    fn speaks_of_lent_memory(&self, value: &ExecutionCondition, condition: &ExecutionCondition) -> bool {
        let ExecutionConditionKind::Trusted(claimed) = condition.kind() else {
            return condition.children().any(|child| self.speaks_of_lent_memory(value, child));
        };

        let claim = self.claim(claimed);

        claim.dependence == Dependence::Contents && !self.owns_claimed(value, &claim)
    }

    /// Whether a value owns the memory that its type requires something of.
    pub(super) fn owns_claimed(&self, value: &ExecutionCondition, claim: &Claim) -> bool {
        claim.is_ownership
            || claim
                .extent
                .as_ref()
                .is_some_and(|extent| self.requires_ownership(value, extent))
    }

    /// Returns what a trusted predicate says about raw memory, without which memory that is and who owns it.
    pub(super) fn claim(&self, claimed: &ExecutionCondition) -> Claim {
        // A predicate of the program may observe anything that its arguments lead to.
        let known = match claimed.kind() {
            ExecutionConditionKind::Predicate(predicate, _) => {
                self.groups.types().predicates.memory_predicate(predicate.definition())
            }
            _ => None,
        };

        let value = match claimed.kind() {
            ExecutionConditionKind::Predicate(predicate, _) if known.is_some() => {
                only_type_argument(self.constants, predicate.substitution())
            }
            _ => None,
        };

        let arguments = claimed.children().collect::<Vec<_>>();

        let extent = match (known.map(|known| known.reach), arguments.as_slice()) {
            (Some(Reach::One { .. }), [pointer, ..]) => Some(Extent { pointer: (*pointer).clone(), count: None }),
            (Some(Reach::Counted), [pointer, count, ..]) => Some(Extent {
                pointer: (*pointer).clone(),
                count: Some((*count).clone()),
            }),
            _ => None,
        };

        Claim {
            dependence: known.map_or(Dependence::Contents, |known| known.dependence),
            memory: Origins::new(),
            value,
            is_storage: value.is_some_and(|value| self.trusted.storage.contains(&value)),
            is_ownership: known.is_some_and(|known| known.is_ownership),
            owner: None,
            extent,
        }
    }

    /// Whether the type of a value also requires that the value owns the memory at a pointer, wherever a claim about
    /// `count` values there says something.
    pub(super) fn requires_ownership(&self, value: &ExecutionCondition, extent: &Extent) -> bool {
        let types = self.groups.types();
        let ty = types.type_of(value).map(|ty| self.constants.unborrowed_type(ty));

        let Some(requirement) = ty.and_then(|ty| self.clauses.types.get(&ty)) else {
            return false;
        };

        let required = |condition| {
            self.trusted_required_of(condition, value)
                .expect("checked conditions belong to this semantic store")
        };

        let is_empty = |unless: &ExecutionCondition| {
            extent.count.as_ref().is_some_and(|count| {
                let Some(ty) = types.type_of(count) else {
                    return false;
                };

                let mut facts = Facts::new([&(unless.clone(), true)]);

                for part in requirement.known().flat_map(required) {
                    self.add(&mut facts, &(part, true));
                }

                let empty = compare(BoundOperator::Equal, count.clone(), integer(ty, BigInt::ZERO));

                self.prove(&mut facts, &empty)
            })
        };

        requirement.known_trusted().flat_map(required).any(|part| {
            let unless = without_trusted(&part);

            self.owned_pointers(&part)
                .into_iter()
                .any(|owned| leads_to(owned, &extent.pointer))
                && (unless == ExecutionCondition::boolean(false) || is_empty(&unless))
        })
    }

    /// Returns the trusted parts of what a type requires of a value.
    pub(super) fn trusted_required_of(
        &self,
        condition: ConstantTermId,
        value: &ExecutionCondition,
    ) -> Result<Vec<ExecutionCondition>, SemanticValueStoreError> {
        let held = [value.without_owners()];
        let parts = self.parts_of(condition, (&held, None), (&held, None))?;

        Ok(parts.into_iter().map(|(condition, _)| condition).collect())
    }

    /// Whether a condition says that someone owns memory. When a type requires it, it belongs to each value, which can
    /// give it away only by moving whole. So it proves nothing else about the value or its parts, and nothing of another
    /// value.
    pub(super) fn claims_ownership(&self, condition: &ExecutionCondition) -> bool {
        !self.owned_pointers(condition).is_empty()
    }

    /// Returns the pointers that a condition says someone owns memory at.
    pub(super) fn owned_pointers<'a>(&self, condition: &'a ExecutionCondition) -> Vec<&'a ExecutionCondition> {
        if let ExecutionConditionKind::Trusted(claimed) = condition.kind()
            && let ExecutionConditionKind::Predicate(predicate, arguments) = claimed.kind()
        {
            let known = self.groups.types().predicates.memory_predicate(predicate.definition());

            return arguments
                .first()
                .filter(|_| known.is_some_and(|known| known.is_ownership))
                .into_iter()
                .collect();
        }

        condition.children().flat_map(|child| self.owned_pointers(child)).collect()
    }

    /// Returns the conditions that a condition of a contract is made of, without those about storage, which no trusted
    /// evidence establishes. The inputs come with what they were when the call started, when that is known apart.
    pub(super) fn parts_of(
        &self,
        condition: ConstantTermId,
        (current, entry): (&[ExecutionCondition], Option<&[ExecutionCondition]>),
        (owner, owner_entry): (&[ExecutionCondition], Option<&[ExecutionCondition]>),
    ) -> Result<Vec<ConditionPart>, SemanticValueStoreError> {
        let constants = self.constants;

        self.evident_parts(condition)
            .map(|part| {
                let others = RefCell::new(Vec::new());

                let owners = OwnerInputs {
                    current: owner,
                    entry: owner_entry,
                    trusted: Some(TrustedArguments {
                        owned_arguments: &self.trusted.owned_arguments,
                        others: &others,
                    }),
                };

                let condition = decode_trusted(constants, part, current, entry, owners)?;

                Ok((condition, others.into_inner()))
            })
            .collect()
    }
}

/// Whether a pointer is another one, or made from only that one, so that both lead into the same allocation.
fn leads_to(mut pointer: &ExecutionCondition, target: &ExecutionCondition) -> bool {
    loop {
        if pointer == target {
            return true;
        }

        let mut children = pointer.children();

        match (children.next(), children.next()) {
            (Some(only), None) => pointer = only,
            _ => return false,
        }
    }
}
