use hashbrown::{HashMap, HashSet};

use bray_bound_tree::StorageProjection;
use bray_ir::{MirAsyncOperation, MirOperation, MirOperationId, MirOperationKind};
use bray_symbols::{BorrowKind, SemanticValueStoreError, TypeData, TypeId};

use super::model::TrustedConditions;
use crate::ExecutionCondition;
use crate::execution_guarantees::parts::part_of;
use crate::flow::dataflow::BodyLocation;
use crate::flow::known::find::BodyPremises;
use crate::flow::known::operations::{ContractCall, StartedCall, call_operands};
use crate::flow::terms::BodyTerms;

/// A value that an operation gives to a body or may change.
struct Reached {
    ty: TypeId,
    /// The value by its name and by its owner, when the body can tell which value it is.
    named: Option<[ExecutionCondition; 2]>,
    /// Whether the value itself may be new to the body, and not only what a mutable reference in it leads to.
    is_new: bool,
    /// Whether the body has it only once the operation has completed. An argument can change before a call fails.
    is_result: bool,
}

/// What the type of a value that a body gets says.
pub(super) struct Obtained {
    pub(super) condition: ExecutionCondition,
    /// Whether the body has the value only once the operation that gives it has completed.
    pub(super) is_result: bool,
}

impl TrustedConditions<'_, '_> {
    /// Adds what the types of the values that the body gets say about trusted predicates, to end evidence that says the
    /// opposite. That includes the values in one that the body gets, whether the body uses them or not, but not what only
    /// trusted statements say is there, such as what a pointer addresses.
    pub(super) fn add_obtained(&mut self, owners: &BodyTerms<'_>) -> Result<(), SemanticValueStoreError> {
        let premises = self.premises;

        if !self.deny_predicates() || !premises.clauses.require_trusted_of_values() {
            return Ok(());
        }

        let owned = premises.owners_of_calls(owners, |_, operation| is_call(operation));
        let mut frames = HashMap::new();
        let mut found = Vec::new();

        for block in premises.facts.order() {
            let mut started = None::<StartedCall>;

            premises.terms.visit_block(*block, |location, terms| {
                if let Some(call) = started.take() {
                    let after = call.after(premises, terms);
                    let before = call.before();
                    let types = premises.argument_types(call.operation);
                    let owners = &owned[&call.operation].after;

                    for (index, ty) in types.into_iter().enumerate() {
                        let Some(ty) = ty else {
                            continue;
                        };

                        let is_unknown = after[index].contains_unknown();

                        // What the call only reads, the body had before.
                        if after[index] == before[index] && !is_unknown {
                            continue;
                        }

                        let is_replaceable = matches!(
                            premises.constants.type_data(ty),
                            TypeData::Borrow { kind: BorrowKind::Mutable, .. }
                        );

                        let is_borrowed = premises.constants.unborrowed_type(ty) != ty;

                        // A shared borrow gives nothing to whoever lends it.
                        if is_borrowed && !is_replaceable {
                            continue;
                        }

                        found.push((
                            call.completion(),
                            Reached {
                                ty,
                                named: named(&after[index], &owners[index]),
                                is_new: is_replaceable,
                                is_result: false,
                            },
                        ));
                    }

                    if let Some(ty) = premises.obtained_type(call.completion()) {
                        // The run result of a task isn't what the call of the task returns.
                        let result = after
                            .last()
                            .zip(owners.last())
                            .filter(|_| call.completed_when(premises, terms).is_none());

                        found.push((
                            call.completion(),
                            Reached {
                                ty,
                                named: result.and_then(|(value, owner)| named(value, owner)),
                                is_new: true,
                                is_result: true,
                            },
                        ));
                    }
                }

                let BodyLocation::Operation(id) = location else {
                    return;
                };

                let operation = premises.operation(id);

                if is_call(operation) {
                    let call = StartedCall::new(id, operation, terms);

                    if ContractCall::of(operation).is_some_and(|contract| !contract.completes) {
                        frames.insert(id, call.clone());
                    }

                    started = Some(call);

                    return;
                }

                started = premises.completed_call(&frames, *block, id);

                // A frame that the body didn't make itself can change any value that the body has.
                if started.is_none() && completes_frame(operation) {
                    let held = premises.unit.storages().iter().map(|storage| storage.ty());

                    found.extend(
                        held.chain(premises.obtained_type(id))
                            .map(|ty| (id, Reached { ty, named: None, is_new: true, is_result: false })),
                    );
                }
            });
        }

        for (operation, reached) in found {
            let mut said = Vec::new();

            self.add_said(&reached, &mut Vec::new(), &mut HashSet::new(), &mut said)?;

            if !said.is_empty() {
                let step = self.steps.entry(BodyLocation::Operation(operation)).or_default();
                let is_result = reached.is_result;

                step.obtained
                    .extend(said.into_iter().map(|condition| Obtained { condition, is_result }));
            }
        }

        Ok(())
    }

    /// Adds what the type of a value requires of it, and what the types of the values in it require of those. `around` has
    /// the types of the values around it, and `unnamed` the types of the values without a name that `said` already covers.
    fn add_said(
        &self,
        reached: &Reached,
        around: &mut Vec<TypeId>,
        unnamed: &mut HashSet<(TypeId, bool)>,
        said: &mut Vec<ExecutionCondition>,
    ) -> Result<(), SemanticValueStoreError> {
        let premises = self.premises;
        let types = premises.groups.types();
        let ty = premises.constants.unborrowed_type(reached.ty);

        // A type can hold itself, such as through an owned indirection, so not every value in it gets a name of its own.
        let named = reached.named.as_ref().filter(|_| !around.contains(&ty));

        // All values of a type without a name say the same.
        if named.is_none() && !unnamed.insert((ty, reached.is_new)) {
            return Ok(());
        }

        if let Some(requirement) = premises.clauses.types.get(&ty).filter(|_| reached.is_new) {
            let [value, owner] = named
                .cloned()
                .unwrap_or_else(|| [BodyTerms::any_value(ty), BodyTerms::any_value(ty)]);

            let (value, owner) = (std::slice::from_ref(&value), std::slice::from_ref(&owner));

            for condition in requirement.known_trusted() {
                let parts = self.parts_of(condition, (value, None), (owner, None))?;

                said.extend(parts.into_iter().map(|(part, _)| part));
            }
        }

        around.push(ty);

        for (part, part_type) in types.parts_of(ty) {
            let reference = types.reference(ty, part);

            // Nobody can replace what a shared reference leads to, so the body had it before.
            if !reached.is_new && reference == Some(BorrowKind::Shared) {
                continue;
            }

            // The body has no name for each element of a sequence, or for what a reference in a value leads to.
            let named = named
                .filter(|_| part != StorageProjection::AnyElement && reference.is_none())
                .map(|named| named.each_ref().map(|whole| part_of(whole, part)));

            let inner = Reached {
                ty: part_type,
                named,
                is_new: reached.is_new || reference == Some(BorrowKind::Mutable),
                is_result: reached.is_result,
            };

            self.add_said(&inner, around, unnamed, said)?;
        }

        around.pop();

        Ok(())
    }
}

impl BodyPremises<'_> {
    /// Returns the type of each argument of a call. An argument that exists at compile time only has none.
    fn argument_types(&self, call: MirOperationId) -> Vec<Option<TypeId>> {
        call_operands(self.operation(call))
            .into_iter()
            .map(|argument| self.unit.operand_type(argument?))
            .collect()
    }

    /// Returns the type of what an operation gives to the body.
    fn obtained_type(&self, id: MirOperationId) -> Option<TypeId> {
        let operation = self.operation(id);

        match (operation.result(), operation.kind()) {
            (Some(result), _) => Some(self.unit.value(result).expect("a result belongs to its body").ty()),
            (
                None,
                MirOperationKind::Async(MirAsyncOperation::CommitAwaitedCompletion {
                    completion: Some(storage), ..
                }),
            ) => {
                let storage = self.unit.storage(*storage).expect("a result storage belongs to its body");

                Some(storage.ty())
            }
            (None, _) => None,
        }
    }
}

/// Returns a value by its name and by its owner, unless one of them is unknown.
fn named(value: &ExecutionCondition, owner: &ExecutionCondition) -> Option<[ExecutionCondition; 2]> {
    (!value.contains_unknown() && !owner.contains_unknown()).then(|| [value.clone(), owner.clone()])
}

fn is_call(operation: &MirOperation) -> bool {
    ContractCall::of(operation).is_some() || matches!(operation.kind(), MirOperationKind::Call(_))
}

/// Whether a frame completes with an operation, whoever made the frame.
fn completes_frame(operation: &MirOperation) -> bool {
    matches!(
        operation.kind(),
        MirOperationKind::Async(
            MirAsyncOperation::CommitAwaitedCompletion { .. } | MirAsyncOperation::ResolveTask { .. }
        )
    )
}
