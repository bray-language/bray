use hashbrown::HashMap;

use bray_bound_tree::BoundUnitKey;
use bray_checker::flow::{BodyOwnership, TerminalTypes, terminal_breaches, written_value};
use bray_checker::terminal_breach_diagnostics;
use bray_compiler_known::RepresentationRole;
use bray_diagnostics::DiagnosticBag;
use bray_ir::{MirOperand, MirUnit};
use bray_symbols::{SymbolKind, TypeAssociatedLifecycleSlot, TypeData, TypeId, TypeWalk};

use super::super::Compilation;
use super::elaboration::BodyAnalysis;
use crate::compilation::generic_constraint::KnownConditions;
use crate::fact::{CancellationToken, FactQueryError};

impl Compilation {
    /// Returns the errors for what a destructor's body does that could give its receiver a graceful-cleanup obligation
    /// again.
    pub(super) fn terminal_errors(
        &self,
        key: &BoundUnitKey,
        analysis: &BodyAnalysis<'_>,
        ownership: &BodyOwnership<'_>,
        cancellation: &CancellationToken,
    ) -> Result<DiagnosticBag, FactQueryError> {
        let mir = analysis.mir;

        let (SymbolKind::Destructor, Some(own)) = (key.declared_owner().kind(), analysis.own) else {
            return Ok(DiagnosticBag::new());
        };

        let receiver_type = *self
            .declared_inputs(own, cancellation)?
            .0
            .first()
            .expect("a destructor declares its receiver as its first input");

        let mut graceful = HashMap::new();

        for ty in mentioned_types(mir) {
            self.is_graceful(ty, &mut graceful)?;
        }

        let receiver_graceful = self.is_graceful(receiver_type, &mut graceful)?;
        let borrows_graceful = self.borrows_graceful(receiver_type, &mut graceful)?;
        let receiver = self.cleanup_receiver(key, mir)?;

        let graceful = |ty: TypeId| {
            *graceful.get(&ty).unwrap_or_else(|| {
                panic!("the check of a destructor asks only about the types of its body, not {ty:?}")
            })
        };

        let types = TerminalTypes {
            graceful: &graceful,
            receiver_graceful,
            borrows_graceful,
        };

        let breaches = terminal_breaches(ownership, analysis.terms, receiver.as_ref(), &types);

        if breaches.is_empty() {
            return Ok(DiagnosticBag::new());
        }

        self.check_unit(key, cancellation, |request| {
            terminal_breach_diagnostics(request, mir, &breaches)
        })
    }

    /// Whether the end of a value of a type may run a finalizer: its own, or one of a part that it owns.
    fn is_graceful(&self, ty: TypeId, known: &mut HashMap<TypeId, bool>) -> Result<bool, FactQueryError> {
        if let Some(graceful) = known.get(&ty) {
            return Ok(*graceful);
        }

        let values = self.semantic_value_store()?;

        // What a borrow leads to may be asked about, but its end runs nothing.
        if let TypeData::Borrow { target, .. } = values.type_data(ty) {
            self.is_graceful(*target, known)?;
        }

        let mut walk = TypeWalk::new(values, [ty]);
        let mut graceful = false;

        while !graceful && let Some(part) = walk.next_type() {
            if let Some(known) = known.get(&part) {
                graceful = *known;

                continue;
            }

            match values.type_data(part) {
                TypeData::Borrow { .. } | TypeData::Error | TypeData::ExactInteger { .. } | TypeData::Callable(_) => {}
                TypeData::Array { element: part, .. }
                | TypeData::FlexibleArray(part)
                | TypeData::Slice(part)
                | TypeData::Nullable(part)
                | TypeData::OwnedIndirection { target: part, .. } => walk.add_parts([*part]),
                TypeData::Tuple(elements) => walk.add_parts(elements.iter().copied()),
                TypeData::Named { .. } if self.keeps_no_parts(part)? => {}
                TypeData::Named { .. } => {
                    graceful = self.has_finalizer(part)?;

                    walk.add_parts(self.cleanup_parts(part)?.iter().map(|part| part.result_type()));
                }
                // What isn't known here may run anything.
                TypeData::TypeParameter(_)
                | TypeData::ContextualSelf(_)
                | TypeData::TypeValuedMemberProjection { .. }
                | TypeData::TraitView(_)
                | TypeData::Generator(_) => graceful = true,
            }
        }

        let graceful = graceful || walk.is_endless();

        known.insert(ty, graceful);

        Ok(graceful)
    }

    /// Whether a type has a compiler-known representation that runs no finalizer of its own and of no part.
    fn keeps_no_parts(&self, ty: TypeId) -> Result<bool, FactQueryError> {
        let representation = self
            .available_compiler_known_symbols()
            .type_representation(self.semantic_value_store()?, ty);

        Ok(!matches!(
            representation,
            None | Some(
                RepresentationRole::Result | RepresentationRole::RunResult | RepresentationRole::ConversionError
            )
        ))
    }

    fn has_finalizer(&self, ty: TypeId) -> Result<bool, FactQueryError> {
        let finalizer = self.selected_lifecycle_signature(
            ty,
            TypeAssociatedLifecycleSlot::Finalizer,
            &KnownConditions::default(),
            &self.state.cancellation,
        )?;

        Ok(finalizer.value().is_some())
    }

    /// Whether a value of a type borrows values whose end may run a finalizer, in the parts that it owns.
    fn borrows_graceful(&self, ty: TypeId, known: &mut HashMap<TypeId, bool>) -> Result<bool, FactQueryError> {
        let mut pending = vec![ty];
        let mut seen = hashbrown::HashSet::new();

        while let Some(ty) = pending.pop() {
            if !seen.insert(ty) {
                continue;
            }

            let values = self.semantic_value_store()?;

            match values.type_data(ty) {
                TypeData::Borrow { target, .. } => {
                    if self.is_graceful(*target, known)? {
                        return Ok(true);
                    }
                }
                TypeData::Array { element: part, .. }
                | TypeData::Nullable(part)
                | TypeData::OwnedIndirection { target: part, .. } => pending.push(*part),
                TypeData::Tuple(elements) => pending.extend(elements.iter().copied()),
                TypeData::Named { .. } => {
                    pending.extend(self.cleanup_parts(ty)?.iter().map(|part| part.result_type()));
                }
                // A borrow inside a value whose type isn't known here may lead anywhere.
                TypeData::TypeParameter(_)
                | TypeData::ContextualSelf(_)
                | TypeData::TypeValuedMemberProjection { .. }
                | TypeData::Generator(_) => return Ok(true),
                _ => {}
            }
        }

        Ok(false)
    }
}

/// Returns the types of the storages, values and places of a body, which its check asks about.
fn mentioned_types(mir: &MirUnit) -> Vec<TypeId> {
    let mut types = mir.storages().iter().map(|storage| storage.ty()).collect::<Vec<_>>();

    for (_, operation) in mir.operations_with_ids() {
        if let Some(value) = operation.result().and_then(|result| mir.value(result)) {
            types.push(value.ty());
        }

        operation.kind().for_each_operand(|operand| {
            if let MirOperand::Copy(place) | MirOperand::Move(place) = operand {
                types.push(place.ty());
                types.extend(place.projections().iter().map(|part| part.result_type()));
            }
        });

        operation.kind().for_each_place_effect(|_, projections, _| {
            types.extend(projections.iter().map(|part| part.result_type()));
        });

        if let bray_ir::MirOperationKind::Memory(memory) = operation.kind() {
            types.extend(memory.operand_types().iter().copied());
            types.extend(written_value(memory.kind()));
        }
    }

    types
}
