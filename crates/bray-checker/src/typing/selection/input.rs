use std::collections::BTreeSet;

use bray_bound_tree::{
    BoundExpression, BoundExpressionId, BoundStructuredExpressionKind, CheckedExpressionTypes, ConversionTarget,
    ExpressionTypeResult, SelectedConversion,
};
use bray_symbols::{NamedTypeSymbolId, SemanticValueStore, TypeData, TypeId};

use super::operation::callable_shapes_match;
use crate::representation::{is_scalar, type_representation};
use crate::typing::inference::{
    array_length, contained_type, contextual_numeric_kind, element_values, empty_braces_accept_type, given_values,
    has_type_by_itself, is_absence, is_contextual_variant, is_never, makes_value, named_without_arguments,
    numeric_literal_rejects_type, numeric_literals_accept_type, possible_values, qualified_variant_union,
};
use crate::{CheckerRequestContext, CheckerUnitView};

/// How an argument or a construction input fits the type of its place.
pub(crate) enum InputMatch {
    Accepted(SelectedConversion),
    /// The place doesn't accept a value of this type that the input can have.
    Rejected(TypeId),
    /// An error or a missing type leaves it open.
    Unknown,
}

/// Checks each value that an input can have against the type of its place.
///
/// The values in `formed_views` can each become the trait view next to them, which then counts as their type.
///
/// With `is_overload`, a literal without a type of its own already rules out a type that can't hold it. With `is_final`, a
/// value without a type never gets one, so the type of the input is enough.
pub(crate) fn match_input<C>(
    request: CheckerUnitView<'_, C>,
    types: &CheckedExpressionTypes,
    expression: BoundExpressionId,
    expected: TypeId,
    formed_views: &BTreeSet<(BoundExpressionId, TypeId)>,
    is_overload: bool,
    is_final: bool,
) -> InputMatch
where
    C: CheckerRequestContext + ?Sized,
{
    let actual = types
        .given_value(expression)
        .unwrap_or_else(|| panic!("selection requires a checked type for {expression:?}"));

    // The declaration of the place reports the error in its type. Nothing says which values the place doesn't take.
    if request.semantic_values().type_has_error(expected) {
        return InputMatch::Accepted(SelectedConversion::new(actual.ty(), expected, ConversionTarget::Identity));
    }

    let mut target = accepting_conversion(request, types, expression, actual, expected, formed_views);
    let values = possible_values(request, types, expression);

    // Nothing gives `none` a type once types are final, and then each nullable place still accepts it.
    let is_absent = is_final && values.iter().all(|(value, _)| is_absence(request, *value));
    let mut is_known = !actual.is_recovered() || is_absent;

    // A typed value gives its type to the input at once, so the input then has values that contradict each other. That is
    // reported by itself, unless the values can become views, which gives them one type.
    if actual.is_recovered()
        && formed_views.is_empty()
        && values
            .iter()
            .any(|(value, ty)| !ty.is_recovered() && !types.takes_callable_type(*value))
    {
        return InputMatch::Unknown;
    }

    for (value, ty) in values {
        if let Some(accepted) = accepting_conversion(request, types, value, ty, expected, formed_views) {
            target.get_or_insert(accepted);
            is_known &= is_final || !ty.is_recovered();

            continue;
        }

        match match_parts(request, types, (value, ty), expected, formed_views, is_overload, is_final) {
            Some(InputMatch::Accepted(_)) => {
                target.get_or_insert(ConversionTarget::Identity);
                is_known &= is_final || !ty.is_recovered();

                continue;
            }
            Some(InputMatch::Unknown) => return InputMatch::Unknown,
            Some(InputMatch::Rejected(_)) if is_overload => return InputMatch::Rejected(ty.ty()),
            Some(InputMatch::Rejected(_)) | None => {}
        }

        let is_ruled_out = || {
            numeric_literal_rejects_type(request, value, expected)
                || absence_rejects_type(request, value, expected)
                || !is_final && construction_rejects_type(request, value, expected)
        };

        if !ty.is_recovered() || is_overload && is_ruled_out() {
            return InputMatch::Rejected(ty.ty());
        }

        is_known &= is_final;
    }

    match target {
        Some(target) if is_known => InputMatch::Accepted(SelectedConversion::new(actual.ty(), expected, target)),
        _ => InputMatch::Unknown,
    }
}

/// Whether a value is `none` and a type has no absent state.
fn absence_rejects_type<C>(request: CheckerUnitView<'_, C>, value: BoundExpressionId, expected: TypeId) -> bool
where
    C: CheckerRequestContext + ?Sized,
{
    is_absence(request, value)
        && !matches!(
            request.semantic_values().type_data(expected),
            TypeData::Nullable(_) | TypeData::Error
        )
}

/// Whether a value is a construction that leaves out its type or the generic arguments of it, such as `{ x = 1 }`, `.red`
/// or `List { x = 1 }`, and it can't construct a value of a type.
fn construction_rejects_type<C>(request: CheckerUnitView<'_, C>, value: BoundExpressionId, expected: TypeId) -> bool
where
    C: CheckerRequestContext + ?Sized,
{
    let expected = contained_type(request, expected).unwrap_or(expected);

    let definition = match request.semantic_values().type_data(expected) {
        TypeData::Error => return false,
        TypeData::Named { definition, .. } => Some(definition),
        _ => None,
    };

    let Some(source) = request.view().expression(value) else {
        return false;
    };

    match source {
        BoundExpression::StructConstruction(construction) => match construction.head() {
            Some(head) => named_without_arguments(request, head)
                .is_some_and(|named| definition.map(|definition| definition.into_any()) != Some(named)),
            None => {
                !matches!(definition, Some(NamedTypeSymbolId::Struct(_)))
                    || type_representation(request, expected).is_some_and(is_scalar)
            }
        },
        _ if is_contextual_variant(request, value) => !matches!(definition, Some(NamedTypeSymbolId::Union(_))),
        source => qualified_variant_union(request, source)
            .is_some_and(|union| definition != Some(&NamedTypeSymbolId::Union(union))),
    }
}

/// Whether an argument is a construction that leaves out its type, and a type that names generic parameters has a form
/// that it can't construct, such as an array.
pub(crate) fn construction_rejects_form<C>(
    request: CheckerUnitView<'_, C>,
    argument: BoundExpressionId,
    expected: TypeId,
) -> bool
where
    C: CheckerRequestContext + ?Sized,
{
    let form = contained_type(request, expected).unwrap_or(expected);

    matches!(
        request.semantic_values().type_data(form),
        TypeData::Named { .. } | TypeData::Array { .. } | TypeData::Tuple(_)
    ) && given_values(request.view(), argument).any(|value| construction_rejects_type(request, value, expected))
}

/// Checks each part of a tuple, an array, a box or a borrow against its place in the expected type. An expected type of
/// another form rejects the value until types are final. Returns nothing when only the type of the value can decide.
fn match_parts<C>(
    request: CheckerUnitView<'_, C>,
    types: &CheckedExpressionTypes,
    (value, ty): (BoundExpressionId, ExpressionTypeResult),
    expected: TypeId,
    formed_views: &BTreeSet<(BoundExpressionId, TypeId)>,
    is_overload: bool,
    is_final: bool,
) -> Option<InputMatch>
where
    C: CheckerRequestContext + ?Sized,
{
    let values = request.semantic_values();

    let place = match values.type_data(expected) {
        TypeData::Nullable(contained) => values.type_data(*contained),
        place => place,
    };

    if matches!(place, TypeData::Error) {
        return None;
    }

    let parts = match request.view().expression(value)? {
        BoundExpression::BoxConstruction(construction) => {
            let operand = construction.arguments().first()?.expression();

            match (place, values.type_data(ty.ty())) {
                // The type of the stored value has to implement the trait.
                (TypeData::OwnedIndirection { target, .. }, _) if is_view(values, *target) => return None,
                (TypeData::OwnedIndirection { storage, .. }, TypeData::OwnedIndirection { storage: own, .. })
                    if construction.policy().is_some() && storage != own =>
                {
                    None
                }
                (TypeData::OwnedIndirection { target, .. }, _) => Some(vec![(operand, *target)]),
                _ => None,
            }
        }
        BoundExpression::Structured(structured) if structured.kind() == BoundStructuredExpressionKind::Borrow => {
            let operand = *structured.operands().first()?;

            let is_borrow = matches!(place, TypeData::Borrow { kind, .. } if structured.borrow_kind() == Some(*kind));

            if is_borrow && !takes_type_from_place(request, operand)
                || !is_borrow && has_type_by_itself(request, operand)
            {
                return None;
            }

            match place {
                TypeData::Borrow { target, .. } if is_view(values, *target) => return None,
                // The storage of a `T` is not the storage of a `T?`. An `if` or a block makes new storage.
                TypeData::Borrow { target, .. }
                    if matches!(values.type_data(*target), TypeData::Nullable(_))
                        && makes_value(request.view(), operand) =>
                {
                    return None;
                }
                TypeData::Borrow { kind, target } if structured.borrow_kind() == Some(*kind) => {
                    Some(vec![(operand, *target)])
                }
                _ => None,
            }
        }
        BoundExpression::Structured(structured) => {
            let elements = element_values(request.view(), value);

            if elements.is_empty() {
                // A range has a declared type, whatever the type of its ends is.
                let is_rejected = structured.kind() == BoundStructuredExpressionKind::Range
                    && !matches!(place, TypeData::Named { .. });

                return is_rejected.then(|| InputMatch::Rejected(ty.ty()));
            }

            let is_tuple = structured.kind() == BoundStructuredExpressionKind::Tuple;

            let fits = match (place, values.type_data(ty.ty())) {
                (TypeData::Tuple(places), _) => is_tuple && places.len() == elements.len(),
                (TypeData::Array { length, .. }, TypeData::Array { length: own, .. }) => length == own,
                (TypeData::Array { length, .. }, _) if structured.kind() == BoundStructuredExpressionKind::Array => {
                    *length == array_length(request, elements.len())
                }
                (TypeData::Array { .. }, _) => !is_tuple,
                _ => false,
            };

            fits.then(|| {
                let places = (0..).map(|position| place.element(position).expect("the place has as many elements"));

                elements.into_iter().zip(places).collect()
            })
        }
        _ => return None,
    };

    // Once types are final, a value that should have one by itself has its own error.
    let Some(parts) = parts else {
        return (!is_final || !has_type_by_itself(request, value)).then(|| InputMatch::Rejected(ty.ty()));
    };

    let mut is_known = true;

    for (part, place) in parts {
        match match_input(request, types, part, place, formed_views, is_overload, is_final) {
            InputMatch::Accepted(_) => {}
            InputMatch::Rejected(part) => return Some(InputMatch::Rejected(part)),
            InputMatch::Unknown => is_known = false,
        }
    }

    let accepted = SelectedConversion::new(ty.ty(), expected, ConversionTarget::Identity);

    Some(if is_known {
        InputMatch::Accepted(accepted)
    } else {
        InputMatch::Unknown
    })
}

fn is_view(values: &SemanticValueStore, ty: TypeId) -> bool {
    matches!(values.type_data(ty), TypeData::TraitView(_))
}

/// Whether the place of an expression can decide its type, so that a borrow of it can have the expected type.
fn takes_type_from_place<C>(request: CheckerUnitView<'_, C>, expression: BoundExpressionId) -> bool
where
    C: CheckerRequestContext + ?Sized,
{
    if !makes_value(request.view(), expression) {
        return true;
    }

    given_values(request.view(), expression).any(|value| {
        let is_construction = match request.view().expression(value) {
            Some(BoundExpression::BoxConstruction(_) | BoundExpression::StructConstruction(_)) => true,
            Some(source) => is_contextual_variant(request, value) || qualified_variant_union(request, source).is_some(),
            None => false,
        };

        is_construction
            || contextual_numeric_kind(request, value).is_some()
            || !element_values(request.view(), value).is_empty()
    })
}

fn accepting_conversion<C>(
    request: CheckerUnitView<'_, C>,
    types: &CheckedExpressionTypes,
    value: BoundExpressionId,
    actual: ExpressionTypeResult,
    expected: TypeId,
    formed_views: &BTreeSet<(BoundExpressionId, TypeId)>,
) -> Option<ConversionTarget>
where
    C: CheckerRequestContext + ?Sized,
{
    let values = request.semantic_values();
    let takes_callable_type = types.takes_callable_type(value);

    // A function or a lambda takes the type of its place. Its own contract is compared with that type once all types
    // are known.
    let has_type = |ty| {
        actual.ty() == ty
            || takes_callable_type && callable_shapes_match(values, actual.ty(), ty)
            || formed_views.contains(&(value, ty))
    };

    let accepts_absence = is_absence(request, value) && matches!(values.type_data(expected), TypeData::Nullable(_));

    if has_type(expected) || accepts_absence || empty_braces_accept_type(request, value, expected) {
        Some(ConversionTarget::Identity)
    } else if is_never(request, actual) {
        // The call never gets such a value.
        Some(ConversionTarget::Identity)
    } else if matches!(values.type_data(expected), TypeData::Nullable(contained) if has_type(*contained)) {
        Some(ConversionTarget::NullablePresent)
    } else if numeric_literals_accept_type(request, value, expected) {
        Some(ConversionTarget::BuiltInScalar)
    } else if matches!(values.type_data(expected), TypeData::Nullable(contained) if numeric_literals_accept_type(request, value, *contained))
    {
        Some(ConversionTarget::NullablePresent)
    } else {
        None
    }
}
