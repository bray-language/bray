use bray_binder::{BindingQueryContext, SymbolQueryProvider};
use bray_checker::{CheckerUnitView, semantic_unit_context, type_is_copyable};
use bray_symbols::{
    BorrowKind, CallableSignatureQuery, ImplementationInstanceId, ImplementationRequirementKey, ReceiverMode,
    SymbolQueryRequest, TraitApplicationId, TraitCallableMemberSymbolId, TypeData, TypeId,
};

use crate::compilation::binder::{CompilationBindingContext, binding_query_error};
use crate::compilation::checker::{CompilationCheckerContext, checker_result};
use crate::fact::FactQueryError;

use super::super::model::OperationSite;

/// The type that an implementation is selected for, its trait and member, and the selection.
pub(super) type ParticipatingMember = (
    TypeId,
    TraitApplicationId,
    TraitCallableMemberSymbolId,
    ImplementationRequirementKey,
    ImplementationInstanceId,
);

fn receiver_mode(
    context: &CompilationBindingContext<'_>,
    member: TraitCallableMemberSymbolId,
) -> Result<Option<ReceiverMode>, FactQueryError> {
    let signature = context
        .resolve_symbol_query(SymbolQueryRequest::<CallableSignatureQuery>::new(member.into()))
        .map_err(binding_query_error)?;

    Ok(signature.value().receiver().map(|receiver| receiver.mode()))
}

/// Whether an implementation for every type would call a method that only reads its receiver for a borrow itself. The
/// name of the borrow stands for the value behind it, so this would surprise, as when `clone()` copies the borrow.
pub(super) fn would_read_the_borrow(
    context: &CompilationBindingContext<'_>,
    implemented: TypeId,
    subject: TypeId,
    member: TraitCallableMemberSymbolId,
) -> Result<bool, FactQueryError> {
    let values = context.semantic_values();

    Ok(matches!(values.type_data(implemented), TypeData::TypeParameter(_))
        && matches!(values.type_data(subject), TypeData::Borrow { .. })
        && receiver_mode(context, member)? == Some(ReceiverMode::Shared))
}

/// Whether the code around an operation can copy values of a type.
fn is_copyable(site: &OperationSite<'_, '_>, ty: TypeId) -> Result<bool, FactQueryError> {
    let checker = CompilationCheckerContext::new(*site.binding_context);
    let semantic_context = semantic_unit_context(site.binding_context.symbols(), site.unit);
    let request = CheckerUnitView::new(site.unit, &semantic_context, &checker);

    Ok(*checker_result(type_is_copyable(request, ty))?.value())
}

/// Whether a receiver gives the authority that a member of `subject` needs over the value it reaches.
pub(super) fn accepts_receiver(
    site: &OperationSite<'_, '_>,
    receiver: TypeId,
    subject: TypeId,
    member: TraitCallableMemberSymbolId,
) -> Result<bool, FactQueryError> {
    let context = site.binding_context;

    let Some(borrow) = context.semantic_values().implicit_projection(receiver, subject).flatten() else {
        return Ok(true);
    };

    match receiver_mode(context, member)? {
        None | Some(ReceiverMode::Shared) => Ok(true),
        Some(ReceiverMode::Mutable) => Ok(borrow == BorrowKind::Mutable),
        Some(ReceiverMode::Consuming | ReceiverMode::ConsumingMutable) => is_copyable(site, subject),
    }
}

/// Keeps the members that receiver matching accepts, and those of one implementation or one trait application once.
pub(super) fn keep_matching_arms(
    site: &OperationSite<'_, '_>,
    candidates: &mut Vec<ParticipatingMember>,
    receiver: TypeId,
) -> Result<(), FactQueryError> {
    let context = site.binding_context;
    let values = context.semantic_values();
    let mut fitting = Vec::with_capacity(candidates.len());

    // A borrow lends the value it reaches, and a method that consumes that value needs a copy of it. Where another
    // implementation fits, one that needs more authority over the value doesn't participate. If none fits, all stay, so
    // that the call can say what is wrong.
    for candidate in candidates.iter() {
        if accepts_receiver(site, receiver, candidate.0, candidate.2)? {
            fitting.push(*candidate);
        }
    }

    if !fitting.is_empty() {
        *candidates = fitting;
    }

    // One implementation that fits several of the types is one arm, and so are several implementations of one trait
    // application. The call uses the one for the innermost type, which comes last.
    let arms = candidates
        .iter()
        .map(|candidate| {
            (
                candidate.0,
                candidate.1,
                values.implementation_instance_data(candidate.4).definition(),
            )
        })
        .collect::<Vec<_>>();

    let mut position = 0;

    candidates.retain(|_| {
        let (subject, application, implementation) = arms[position];

        position += 1;

        !arms[position..]
            .iter()
            .any(|arm| arm.0 != subject && (arm.1 == application || arm.2 == implementation))
    });

    Ok(())
}
