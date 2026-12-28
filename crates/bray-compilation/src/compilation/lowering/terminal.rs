use hashbrown::HashMap;
use std::cell::RefCell;

use bray_bound_tree::BoundUnitKey;
use bray_checker::flow::{BodyOwnership, TerminalTypes, terminal_breaches};
use bray_checker::terminal_breach_diagnostics;
use bray_compiler_known::RepresentationRole;
use bray_diagnostics::DiagnosticBag;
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

        let mut known = HashMap::new();
        let receiver_graceful = self.is_graceful(receiver_type, &mut known)?;
        let borrows_graceful = self.borrows_graceful(receiver_type, &mut known)?;
        let receiver = self.cleanup_receiver(key, mir)?;

        let known = RefCell::new(known);
        let failure = RefCell::new(None);

        // The check asks about types that only the declarations of called functions name, so it gets its answers when it
        // asks.
        let graceful = |ty: TypeId| match self.is_graceful(ty, &mut known.borrow_mut()) {
            Ok(graceful) => graceful,
            Err(error) => {
                failure.borrow_mut().get_or_insert(error);

                false
            }
        };

        let types = TerminalTypes {
            graceful: &graceful,
            receiver_graceful,
            borrows_graceful,
        };

        let breaches = terminal_breaches(ownership, analysis.terms, receiver.as_ref(), &types);

        if let Some(error) = failure.take() {
            return Err(error);
        }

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

        let mut walk = TypeWalk::new(values, [ty]);
        let mut graceful = false;

        while !graceful && let Some(part) = walk.next_type() {
            if let Some(known) = known.get(&part) {
                graceful = *known;

                continue;
            }

            match values.type_data(part) {
                // The end of a borrow runs nothing.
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
