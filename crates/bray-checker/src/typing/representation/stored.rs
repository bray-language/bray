use std::convert::Infallible;

use bray_diagnostics::{
    Diagnostic, DiagnosticArg, DiagnosticKind, DiagnosticLabel, DiagnosticLabelKind, DiagnosticNote,
    DiagnosticNoteKind, DiagnosticStoredTypeProblem, SeverityKind,
};
use bray_source::SourceSpan;
use bray_symbols::{DeclaredTypeRepresentation, NamedTypeSymbolId, SemanticValueStore, TypeData, TypeId};

use crate::representation::type_representation_for_context;
use crate::{CheckerQueryError, CheckerRequestContext};

/// Whether a type is a slice or a trait view, which has no fixed size.
pub(crate) fn is_unsized(values: &SemanticValueStore, ty: TypeId) -> bool {
    matches!(values.type_data(ty), TypeData::Slice(_) | TypeData::TraitView(_))
}

/// Whether the size of a struct is not known: it has neither a body nor a declared size, or it ends in a flexible array.
pub(super) fn has_unknown_size(values: &SemanticValueStore, representation: &DeclaredTypeRepresentation) -> bool {
    representation.is_incomplete() || representation.has_flexible_trailing_member(values)
}

/// Returns why no place can hold a value of a type: the type is or contains a slice, a trait view or a struct without a
/// known size. The fields of named types are checked where those types are declared.
pub fn stored_type_problem<C>(
    request: &C,
    ty: TypeId,
) -> Result<Option<DiagnosticStoredTypeProblem>, CheckerQueryError<C::UpstreamError>>
where
    C: CheckerRequestContext + ?Sized,
{
    let values = request.semantic_values();

    find_stored_type(values, ty, |ty, data| {
        Ok(match data {
            TypeData::Slice(_) => Some(DiagnosticStoredTypeProblem::Slice),
            TypeData::TraitView(_) => Some(DiagnosticStoredTypeProblem::TraitView),
            // A built-in type has no body either, but its size is known.
            TypeData::Named { definition: definition @ NamedTypeSymbolId::Struct(_), .. }
                if type_representation_for_context(request, ty).is_none() =>
            {
                let representation = request.declared_type_representation(*definition)?;

                has_unknown_size(values, representation.value()).then_some(DiagnosticStoredTypeProblem::UnknownSize)
            }
            _ => None,
        })
    })
}

/// Returns the generic parameters in a type, or the borrows and boxes of them, that decide whether a place can hold a
/// value of the type, in the order in which `stored_type_problem` looks at them.
pub fn stored_type_parameters(values: &SemanticValueStore, ty: TypeId) -> Vec<TypeId> {
    let is_parameter = |ty| matches!(values.type_data(ty), TypeData::TypeParameter(_) | TypeData::ContextualSelf(_));
    let mut parameters = Vec::new();

    find_stored_type(values, ty, |ty, data| {
        let decides = match data {
            TypeData::Borrow { target, .. } | TypeData::OwnedIndirection { target, .. } => is_parameter(*target),
            _ => is_parameter(ty),
        };

        if decides {
            parameters.push(ty);
        }

        Ok::<_, Infallible>(None::<()>)
    })
    .unwrap_or_else(|never| match never {});

    parameters
}

/// Passes a type and what a value of it holds to `find`, until `find` returns something.
fn find_stored_type<T, E>(
    values: &SemanticValueStore,
    ty: TypeId,
    mut find: impl FnMut(TypeId, &TypeData) -> Result<Option<T>, E>,
) -> Result<Option<T>, E> {
    let mut pending = vec![ty];

    while let Some(ty) = pending.pop() {
        let data = values.type_data(ty);

        if let Some(found) = find(ty, data)? {
            return Ok(Some(found));
        }

        match data {
            TypeData::Array { element, .. } | TypeData::Nullable(element) => pending.push(*element),
            TypeData::Tuple(elements) => pending.extend(elements.iter().copied()),
            TypeData::Borrow { target, .. } | TypeData::OwnedIndirection { target, .. } => {
                match values.type_data(*target) {
                    TypeData::Slice(element) => pending.push(*element),
                    // A parameter behind a borrow or a box can stand for a slice or a trait view.
                    TypeData::TraitView(_) | TypeData::TypeParameter(_) | TypeData::ContextualSelf(_) => {}
                    // The address of a struct says nothing about its size.
                    TypeData::Named { .. } => {}
                    _ => pending.push(*target),
                }
            }
            TypeData::Callable(callable) => {
                pending.extend(callable.parameters().iter().map(|parameter| parameter.ty()));
                pending.push(callable.result());
            }
            _ => {}
        }
    }

    Ok(None)
}

/// Creates the error for a type that no place can hold.
pub fn invalid_stored_type_diagnostic(span: SourceSpan, problem: DiagnosticStoredTypeProblem) -> Diagnostic {
    let label = match problem {
        DiagnosticStoredTypeProblem::Slice
        | DiagnosticStoredTypeProblem::TraitView
        | DiagnosticStoredTypeProblem::UnknownSize => {
            DiagnosticLabelKind::UnsizedValue
        }
        DiagnosticStoredTypeProblem::FlexibleArrayRequiresFinalCStructField
        | DiagnosticStoredTypeProblem::FlexibleArrayElementRequiresPlainCStorage
        | DiagnosticStoredTypeProblem::ContextualSelf
        | DiagnosticStoredTypeProblem::ReferencedTypeHasNoFiniteRepresentation => {
            DiagnosticLabelKind::InvalidTypeRepresentationContract
        }
    };

    Diagnostic::new(DiagnosticKind::CheckingInvalidStoredType, SeverityKind::Error)
        .with_primary_span(span)
        .with_label(DiagnosticLabel::primary(label, span))
        .with_arg(DiagnosticArg::stored_type_problem(problem))
        .with_note(DiagnosticNote::new(DiagnosticNoteKind::StoredTypeRequiresIndirection))
}
