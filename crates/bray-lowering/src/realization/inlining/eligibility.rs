use std::collections::BTreeMap;

use bray_compiler_known::RepresentationRole;
use bray_ir::{
    MirBinaryOperator, MirCall, MirCallTarget, MirEdge, MirOperand, MirOperationKind, MirPredicateReference,
    MirStorageKind, MirTerminatorKind, MirUnaryOperator, MirUnit, MirUnitKind,
};
use bray_symbols::{AnySymbolId, BorrowKind, SemanticReference, TypeData, TypeId};

use super::expansion::Inliner;
use super::sites::has_loop;
use crate::realization::InliningContext;

/// The concrete types of an inlining candidate's body and how the body receives its arguments.
pub(super) enum InlineBody {
    /// Arguments replace scalar parameter reads, and callable references stay unchanged.
    Scalar(BTreeMap<TypeId, TypeId>),
    /// Arguments are stored into parameter storage, and callable references need concrete replacements.
    Stored(BTreeMap<TypeId, TypeId>),
}

/// A borrow that a function receives.
struct ReceivedBorrow {
    kind: BorrowKind,
    is_slice: bool,
}

/// Whether a call in a body needs the implementation that the body runs for, which another body doesn't know. That is
/// the case for a member of a trait, and for a condition of the trait function that the body belongs to.
fn depends_on_implementation(call: &MirCall) -> bool {
    call.trait_dispatch().is_some()
        || matches!(
            call.target(),
            MirCallTarget::Predicate(MirPredicateReference::Clause { callable, .. })
                if matches!(callable.instance().definition().symbol(), AnySymbolId::TraitCallableMember(_))
        )
}

/// Whether an operation only stores or constructs values, which cannot fail.
fn only_builds_values(operation: &MirOperationKind) -> bool {
    matches!(
        operation,
        MirOperationKind::Store { .. }
            | MirOperationKind::Construct(_)
            | MirOperationKind::Aggregate(_)
            | MirOperationKind::Elements(_)
    )
}

impl<C: InliningContext> Inliner<'_, C> {
    /// Returns whether a body can take the place of a call at all, whatever remains of it once its own calls are
    /// expanded. Expansion changes neither the generic arguments of an instance nor its parameters, and only adds
    /// to what the body does itself.
    pub(super) fn may_replace_calls(&self, instance: &C::Instance, body: &MirUnit) -> Result<bool, C::Error> {
        if matches!(body.kind(), MirUnitKind::ProtectedAsyncFrame(_)) {
            return Ok(true);
        }

        let has_bindings = self.context.has_substitution_bindings(instance);

        let builds_values = body.operations().iter().all(|operation| {
            matches!(operation.kind(), MirOperationKind::Call(_)) || only_builds_values(operation.kind())
        });

        if !has_bindings && (builds_values || self.borrows_input(body)) {
            return Ok(true);
        }

        // Any other body has to be a scalar one.
        for storage in body.storages() {
            if matches!(storage.kind(), MirStorageKind::Parameter(_))
                && self.concrete_scalar_type(storage.ty(), instance)?.is_none()
            {
                return Ok(false);
            }
        }

        Ok(true)
    }

    /// Whether a function borrows a value with a known size. The caller keeps such a value in memory for a call, which
    /// costs more than the larger code.
    pub(super) fn borrows_sized_value(&self, instance: &C::Instance, body: &MirUnit) -> Result<bool, C::Error> {
        let borrows = self.received_borrows(instance, body)?;

        Ok(borrows.iter().any(|borrow| !borrow.is_slice))
    }

    /// Whether a function with a loop changes something while it uses several slices.
    ///
    /// Only the parameters of a function say that its borrows lead to different values. The backend needs that to
    /// calculate several elements at once, and it can take the function in with what the parameters say.
    pub(super) fn loops_over_separate_slices(&self, instance: &C::Instance, body: &MirUnit) -> Result<bool, C::Error> {
        let borrows = self.received_borrows(instance, body)?;

        Ok(borrows.iter().filter(|borrow| borrow.is_slice).count() > 1
            && borrows.iter().any(|borrow| borrow.kind == BorrowKind::Mutable)
            && has_loop(body))
    }

    /// Returns the borrows that a function receives.
    fn received_borrows(&self, instance: &C::Instance, body: &MirUnit) -> Result<Vec<ReceivedBorrow>, C::Error> {
        let values = self.context.semantic_values();
        let mut borrows = Vec::new();

        for storage in body.storages() {
            if !matches!(storage.kind(), MirStorageKind::Parameter(_)) {
                continue;
            }

            let ty = self.context.substituted_type(instance, storage.ty())?;

            if let TypeData::Borrow { kind, target } = *values.type_data(ty) {
                let is_slice = matches!(values.type_data(target), TypeData::Slice(_));

                borrows.push(ReceivedBorrow { kind, is_slice });
            }
        }

        Ok(borrows)
    }

    fn borrows_input(&self, body: &MirUnit) -> bool {
        let values = self.context.semantic_values();

        body.storages().iter().any(|storage| {
            matches!(storage.kind(), MirStorageKind::Parameter(_))
                && matches!(values.type_data(storage.ty()), TypeData::Borrow { .. })
        })
    }

    /// Returns the concrete types of a frame body that then means the same in every frame.
    pub(super) fn frame_body_types(
        &self,
        instance: &C::Instance,
        body: &MirUnit,
    ) -> Result<Option<BTreeMap<TypeId, TypeId>>, C::Error> {
        let Some(types) = self.concrete_types(instance, body)? else {
            return Ok(None);
        };

        let belongs_to_instance = body.operations().iter().any(|operation| match operation.kind() {
            MirOperationKind::Call(call) => depends_on_implementation(call),
            MirOperationKind::Host(_)
            | MirOperationKind::AnonymousCallable(_)
            | MirOperationKind::DeclaredCallable(_) => true,
            _ => false,
        });

        Ok((!belongs_to_instance).then_some(types))
    }

    /// Returns the concrete type of each type in a body. A body whose constants depend on what belongs to its instance
    /// has none, such as a default body of a trait that reads a constant of `Self`.
    fn concrete_types(
        &self,
        instance: &C::Instance,
        body: &MirUnit,
    ) -> Result<Option<BTreeMap<TypeId, TypeId>>, C::Error> {
        let mut types = BTreeMap::new();

        for ty in body.referenced_types() {
            types.insert(ty, self.context.concrete_type(instance, ty)?);
        }

        let values = self.context.semantic_values();

        let has_open_constants = body
            .referenced_constant_terms()
            .into_keys()
            .any(|term| values.is_generic(SemanticReference::ConstantTerm(term)));

        Ok((!has_open_constants).then_some(types))
    }

    pub(super) fn inline_body_types(
        &self,
        instance: &C::Instance,
        body: &MirUnit,
    ) -> Result<Option<InlineBody>, C::Error> {
        // Scalar templates need only substitute operand types. Rich bodies also
        // retain the selected trait Self and their closed callable references.
        let has_bindings = self.context.has_substitution_bindings(instance);

        // A single block that only stores and constructs values cannot fail, so
        // expanding it never duplicates failure routes.
        let trivial =
            body.blocks().len() == 1 && body.operations().iter().all(|operation| only_builds_values(operation.kind()));

        // Replacing a parameter by its argument exposes more constants than storing the argument first.
        if let Some(types) = self.scalar_body_is_eligible(instance, body)? {
            return Ok(Some(InlineBody::Scalar(types)));
        }

        if has_bindings || !(trivial || self.borrows_input(body)) {
            return Ok(None);
        }

        let Some(types) = self.concrete_types(instance, body)? else {
            return Ok(None);
        };

        if body.operations().iter().any(|operation| match operation.kind() {
            MirOperationKind::Call(call) => depends_on_implementation(call),
            MirOperationKind::Memory(memory) => {
                matches!(
                    memory.kind(),
                    // A buffer gets new memory rarely, so that stays out of the function that checks whether it is due.
                    bray_bound_tree::CheckedMemoryOperationKind::InlineAssembly { .. }
                        | bray_bound_tree::CheckedMemoryOperationKind::RawBufferGrow { .. }
                        | bray_bound_tree::CheckedMemoryOperationKind::RawBufferReplace { .. }
                )
            }
            MirOperationKind::Async(_)
            | MirOperationKind::Host(_)
            | MirOperationKind::AnonymousCallable(_)
            | MirOperationKind::DeclaredCallable(_)
            | MirOperationKind::AdmitOutgoing { .. }
            | MirOperationKind::DischargeOutgoing { .. } => true,
            _ => false,
        }) {
            return Ok(None);
        }

        Ok(Some(InlineBody::Stored(types)))
    }

    fn scalar_body_is_eligible(
        &self,
        instance: &C::Instance,
        body: &MirUnit,
    ) -> Result<Option<BTreeMap<TypeId, TypeId>>, C::Error> {
        let mut types = BTreeMap::new();

        for (_, storage) in body.storages_with_ids() {
            let Some(concrete) = self.concrete_scalar_type(storage.ty(), instance)? else {
                return Ok(None);
            };

            if !matches!(
                storage.kind(),
                MirStorageKind::Parameter(_)
                    | MirStorageKind::Local
                    | MirStorageKind::Temporary
                    | MirStorageKind::Return
            ) {
                return Ok(None);
            }

            types.insert(storage.ty(), concrete);
        }

        for value in body.values() {
            let Some(concrete) = self.concrete_scalar_type(value.ty(), instance)? else {
                return Ok(None);
            };

            types.insert(value.ty(), concrete);
        }

        for operation in body.operations() {
            let allowed = match operation.kind() {
                MirOperationKind::Store { destination, value, .. } => {
                    destination.projections().is_empty()
                        && !matches!(
                            body.storage(destination.storage()).expect("valid storage").kind(),
                            MirStorageKind::Parameter(_)
                        )
                        && self.scalar_operand(body, value, instance, &mut types)?
                }
                MirOperationKind::Unary {
                    operator: MirUnaryOperator::Not | MirUnaryOperator::BitwiseNot,
                    operand,
                }
                | MirOperationKind::NumericConversion { operand, .. } => {
                    self.scalar_operand(body, operand, instance, &mut types)?
                }
                MirOperationKind::Binary { operator, left, right } => {
                    matches!(
                        operator,
                        MirBinaryOperator::Equal
                            | MirBinaryOperator::NotEqual
                            | MirBinaryOperator::LessThan
                            | MirBinaryOperator::LessThanOrEqual
                            | MirBinaryOperator::GreaterThan
                            | MirBinaryOperator::GreaterThanOrEqual
                            | MirBinaryOperator::BitwiseAnd
                            | MirBinaryOperator::BitwiseOr
                            | MirBinaryOperator::BitwiseXor
                    ) && self.scalar_operand(body, left, instance, &mut types)?
                        && self.scalar_operand(body, right, instance, &mut types)?
                }
                _ => false,
            };

            if !allowed {
                return Ok(None);
            }
        }

        for block in body.blocks() {
            let allowed = match block.terminator().kind() {
                MirTerminatorKind::Goto(edge) => self.scalar_edge(body, edge, instance, &mut types)?,
                MirTerminatorKind::Return { value } => match value {
                    Some(value) => self.scalar_operand(body, value, instance, &mut types)?,
                    None => true,
                },
                MirTerminatorKind::Branch { condition, then_edge, else_edge } => {
                    self.scalar_operand(body, condition, instance, &mut types)?
                        && self.scalar_edge(body, then_edge, instance, &mut types)?
                        && self.scalar_edge(body, else_edge, instance, &mut types)?
                }
                MirTerminatorKind::Switch { discriminant, cases, otherwise } => {
                    let mut allowed = self.scalar_operand(body, discriminant, instance, &mut types)?
                        && self.scalar_edge(body, otherwise, instance, &mut types)?;

                    for case in cases.iter() {
                        allowed &= self.scalar_edge(body, case.edge(), instance, &mut types)?;
                    }

                    allowed
                }
                _ => false,
            };

            if !allowed {
                return Ok(None);
            }
        }

        Ok(Some(types))
    }

    fn concrete_scalar_type(&self, ty: TypeId, instance: &C::Instance) -> Result<Option<TypeId>, C::Error> {
        let concrete = self.context.substituted_type(instance, ty)?;

        Ok(self.scalar_type(concrete).then_some(concrete))
    }

    fn scalar_edge(
        &self,
        body: &MirUnit,
        edge: &MirEdge,
        instance: &C::Instance,
        types: &mut BTreeMap<TypeId, TypeId>,
    ) -> Result<bool, C::Error> {
        for argument in edge.arguments() {
            if !self.scalar_operand(body, argument, instance, types)? {
                return Ok(false);
            }
        }

        Ok(true)
    }

    fn scalar_operand(
        &self,
        body: &MirUnit,
        operand: &MirOperand,
        instance: &C::Instance,
        types: &mut BTreeMap<TypeId, TypeId>,
    ) -> Result<bool, C::Error> {
        let Some(ty) = body.operand_type(operand) else {
            return Ok(false);
        };

        let Some(concrete) = self.concrete_scalar_type(ty, instance)? else {
            return Ok(false);
        };

        types.insert(ty, concrete);

        Ok(match operand {
            MirOperand::Value(_) | MirOperand::Constant { .. } | MirOperand::Immediate { .. } => true,
            MirOperand::Copy(place) | MirOperand::Move(place) => place.projections().is_empty(),
            MirOperand::ConstantTerm { .. } => false,
        })
    }

    /// Scalar parameters cover boolean, character, integer, and real target scalars.
    fn scalar_type(&self, ty: TypeId) -> bool {
        let TypeData::Named { definition, .. } = self.context.semantic_values().type_data(ty) else {
            return false;
        };

        matches!(
            self.context.representation_role(*definition),
            Some(
                RepresentationRole::ScalarBool
                    | RepresentationRole::ScalarChar
                    | RepresentationRole::ScalarI8
                    | RepresentationRole::ScalarI16
                    | RepresentationRole::ScalarI32
                    | RepresentationRole::ScalarI64
                    | RepresentationRole::ScalarI128
                    | RepresentationRole::ScalarU8
                    | RepresentationRole::ScalarU16
                    | RepresentationRole::ScalarU32
                    | RepresentationRole::ScalarU64
                    | RepresentationRole::ScalarU128
                    | RepresentationRole::ScalarIsize
                    | RepresentationRole::ScalarUsize
                    | RepresentationRole::ScalarR16
                    | RepresentationRole::ScalarR32
                    | RepresentationRole::ScalarR64
                    | RepresentationRole::ScalarR128
            )
        )
    }
}
