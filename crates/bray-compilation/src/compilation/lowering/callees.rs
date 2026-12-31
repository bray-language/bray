//! The declarations behind the calls of a body.

use hashbrown::HashMap;

use bray_ir::{
    MirAsyncOperation, MirCall, MirCallArgument, MirCallTarget, MirOperand, MirOperationKind, MirPlace, MirUnit,
    MirValueOrigin,
};
use bray_symbols::{
    CallableDefinitionId, CallableInstanceData, CallableSymbolId, ImplementationRequirementKey, SemanticValueStore,
    TraitApplicationId, TypeData, TypeId,
};

use super::super::Compilation;
use super::super::trait_refinement::viewed_trait;
use super::declared_inputs::indirect_callee;
use crate::fact::{CancellationToken, FactQueryError};

impl Compilation {
    /// Returns the declaration that a call relies on, also for a method that it reads from the table of a trait view. For a
    /// member of a trait, its arguments say what `Self` stands for. A call of any other function value has only the type of
    /// that value.
    pub(super) fn called_declaration(
        &self,
        mir: &MirUnit,
        call: &MirCall,
        cancellation: &CancellationToken,
    ) -> Result<Option<CallableInstanceData>, FactQueryError> {
        let constants = self.semantic_value_store()?;

        let callee = match call.target() {
            MirCallTarget::Direct(callee) => {
                let instance = callee.instance();

                let Some(dispatch) = call.trait_dispatch() else {
                    return Ok(Some(instance));
                };

                let substitution = constants
                    .with_requirement_self(instance.substitution(), dispatch)
                    .map_err(FactQueryError::SemanticValueStore)?;

                return Ok(Some(CallableInstanceData::new(instance.definition(), substitution)));
            }
            MirCallTarget::Indirect { callee, .. } => callee,
            _ => return Ok(None),
        };

        let Some((view, slot)) = self.view_slot(mir, callee)? else {
            return Ok(None);
        };

        let context = self.binding_context(cancellation)?;
        let viewed = viewed_trait(&context, view_application(constants, view))?;

        // The slots of the default values follow those of the methods.
        let Some(method) = viewed.methods.get(slot) else {
            return Ok(None);
        };

        let application = constants.trait_application_data(method.application);

        // A view leaves out generic methods, so the arguments of the trait are all there are.
        let definition = CallableDefinitionId::try_new(method.followed.into()).expect("a method is callable");

        let substitution = constants
            .with_requirement_self(
                application.substitution(),
                ImplementationRequirementKey::new(view, method.application),
            )
            .map_err(FactQueryError::SemanticValueStore)?;

        Ok(Some(CallableInstanceData::new(definition, substitution)))
    }

    /// Returns the declarations of the methods that a body reads from the tables of trait views, by the called value. The
    /// type of such a value doesn't tell a consumed receiver from a borrowed one.
    pub(super) fn viewed_methods(
        &self,
        mir: &MirUnit,
        cancellation: &CancellationToken,
    ) -> Result<HashMap<MirOperand, CallableSymbolId>, FactQueryError> {
        let mut methods = HashMap::new();

        for operation in mir.operations() {
            if let Some(callee) = indirect_callee(operation.kind())
                && let Some(call) = called(operation.kind())
                && let Some(method) = self.called_declaration(mir, call, cancellation)?
            {
                methods.insert(callee.clone(), method.definition().callable_symbol());
            }
        }

        Ok(methods)
    }

    /// Returns the trait view whose table a called function value comes from, and the position in that table.
    pub(super) fn view_slot(
        &self,
        mir: &MirUnit,
        callee: &MirOperand,
    ) -> Result<Option<(TypeId, usize)>, FactQueryError> {
        let Some(MirOperationKind::PatternProjection { subject, .. }) = produced_by(mir, callee) else {
            return Ok(None);
        };

        let Some(MirOperationKind::TraitViewMethod { operand, slot }) = produced_by(mir, subject) else {
            return Ok(None);
        };

        let view = mir.operand_type(operand).expect("a trait view has a type");
        let slot = usize::try_from(slot.raw()).expect("a table slot fits in memory");

        Ok(Some((self.semantic_value_store()?.unborrowed_type(view), slot)))
    }

    /// Returns the receivers of the calls whose method comes from a trait view, with the type of a borrow of that view
    /// that is as exclusive as the receiver, or of the view itself when the method consumes the value.
    pub(super) fn viewed_receivers(&self, mir: &MirUnit) -> Result<HashMap<MirOperand, TypeId>, FactQueryError> {
        let values = self.semantic_value_store()?;
        let mut receivers = HashMap::new();

        let has_views = mir
            .operations()
            .iter()
            .any(|operation| matches!(operation.kind(), MirOperationKind::TraitViewMethod { .. }));

        if !has_views {
            return Ok(receivers);
        }

        let stored = stored_values(mir);

        for operation in mir.operations() {
            let Some(MirCallArgument::Receiver { value: receiver, .. }) =
                called(operation.kind()).and_then(|call| call.arguments().first())
            else {
                continue;
            };

            let Some(MirOperationKind::PatternProjection { subject, .. }) = produced_by(
                mir,
                kept_in(receiver)
                    .and_then(|place| stored.get(place).copied())
                    .unwrap_or(receiver),
            ) else {
                continue;
            };

            let Some(MirOperationKind::TraitViewMethod { operand, .. }) = produced_by(mir, subject) else {
                continue;
            };

            let type_of = |operand| mir.operand_type(operand).expect("a trait view has a type");
            let view = type_of(operand);

            let viewed = match (values.type_data(type_of(receiver)), values.type_data(view)) {
                (TypeData::Borrow { kind, .. }, TypeData::Borrow { target, .. }) => values
                    .intern_type(TypeData::Borrow { kind: *kind, target: *target })
                    .map_err(FactQueryError::SemanticValueStore)?,
                (_, TypeData::TraitView(_)) => view,
                types => {
                    panic!("a method of a trait view gets a borrow of the value or takes it out of its box: {types:?}")
                }
            };

            receivers.insert(receiver.clone(), viewed);
        }

        Ok(receivers)
    }
}

/// Returns the first value that the body stores in each place. Lowering keeps the receiver of an async call in a storage
/// of its own until the frame takes it.
fn stored_values(mir: &MirUnit) -> HashMap<&MirPlace, &MirOperand> {
    let mut stored = HashMap::new();

    for operation in mir.operations() {
        if let MirOperationKind::Store { destination, value, .. } = operation.kind() {
            stored.entry(destination).or_insert(value);
        }
    }

    stored
}

/// Returns the place that an operand reads.
const fn kept_in(operand: &MirOperand) -> Option<&MirPlace> {
    match operand {
        MirOperand::Copy(place) | MirOperand::Move(place) => Some(place),
        _ => None,
    }
}

/// Returns the applied trait of a trait view.
pub(super) fn view_application(values: &SemanticValueStore, view: TypeId) -> TraitApplicationId {
    let TypeData::TraitView(application) = values.type_data(view) else {
        panic!("a table slot belongs to a trait view");
    };

    *application
}

fn produced_by<'mir>(mir: &'mir MirUnit, operand: &MirOperand) -> Option<&'mir MirOperationKind> {
    let MirOperand::Value(value) = operand else {
        return None;
    };

    let value = mir.value(*value).expect("an operand names a value of its body");

    let MirValueOrigin::Operation(operation) = value.origin() else {
        return None;
    };

    Some(
        mir.operation(operation)
            .expect("a value comes from an operation of its body")
            .kind(),
    )
}

/// Returns the calls of a body whose target has a declaration, with that declaration.
pub(super) fn declared_calls(mir: &MirUnit) -> impl Iterator<Item = (&MirCall, CallableSymbolId)> {
    mir.operations().iter().filter_map(|operation| {
        let call = called(operation.kind())?;

        Some((call, declared_callee(call)?))
    })
}

/// Returns the call that an operation makes, now or once the future that it creates runs.
pub(super) fn called(operation: &MirOperationKind) -> Option<&MirCall> {
    match operation {
        MirOperationKind::Call(call) | MirOperationKind::Async(MirAsyncOperation::CreateFrame { call, .. }) => {
            Some(call)
        }
        _ => None,
    }
}

/// Returns the declaration that an operation relies on, when it runs a callable that has one: a call, or an operation
/// that replaces a call.
pub(super) fn declared_operation(operation: &MirOperationKind) -> Option<CallableSymbolId> {
    declared_instance(operation).map(|instance| instance.definition().callable_symbol())
}

/// Returns the same declaration with its generic arguments.
pub(super) fn declared_instance(operation: &MirOperationKind) -> Option<CallableInstanceData> {
    match operation {
        MirOperationKind::Memory(memory) => memory.contract().map(|contract| contract.callable()),
        operation => match called(operation)?.target() {
            MirCallTarget::Direct(reference) => Some(reference.instance()),
            _ => None,
        },
    }
}

/// Returns the declaration that a call relies on, when its target has one.
pub(super) fn declared_callee(call: &MirCall) -> Option<CallableSymbolId> {
    match call.target() {
        MirCallTarget::Direct(reference) => Some(reference.instance().definition().callable_symbol()),
        _ => None,
    }
}
