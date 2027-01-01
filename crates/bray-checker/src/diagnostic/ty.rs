use bray_compiler_known::RepresentationRole;
use bray_diagnostics::{DiagnosticName, DiagnosticNamedType, DiagnosticType, DiagnosticTypeArgument};
use bray_symbols::{
    AnySymbolId, AvailableCompilerKnownSymbols, GenericArgument, GenericSubstitutionId, NamedTypeSymbolId,
    TraitApplicationId, TypeData, TypeId,
};

use super::path::diagnostic_declaration_path;
use crate::{CheckerQueryError, CheckerRequestContext};

/// Describes one semantic type through the stable diagnostic vocabulary.
pub fn diagnostic_type<C>(context: &C, ty: TypeId) -> Result<DiagnosticType, CheckerQueryError<C::UpstreamError>>
where
    C: CheckerRequestContext + ?Sized,
{
    diagnostic_type_within(context, ty, &mut { DiagnosticType::PART_LIMIT })
}

/// Describes a type in at most as many parts as `budget` has left.
pub fn diagnostic_type_within<C>(
    context: &C,
    ty: TypeId,
    budget: &mut usize,
) -> Result<DiagnosticType, CheckerQueryError<C::UpstreamError>>
where
    C: CheckerRequestContext + ?Sized,
{
    let Some(remaining) = budget.checked_sub(1) else {
        return Ok(DiagnosticType::Elided);
    };

    *budget = remaining;

    let data = context.semantic_values().type_data(ty);

    let diagnostic = match data {
        TypeData::ExactInteger { .. } => {
            panic!("post-checking exact intermediate has no source-visible diagnostic type: {ty:?}")
        }
        TypeData::Error => DiagnosticType::Error,
        TypeData::Named { definition, substitution } => {
            match diagnostic_named_representation(context.available_compiler_known_symbols(), *definition) {
                Some(diagnostic) => diagnostic,
                None => diagnostic_application(context, definition.into_any(), *substitution, budget)?
                    .map_or(DiagnosticType::Unknown, DiagnosticType::Named),
            }
        }
        TypeData::TypeParameter(parameter) => diagnostic_generic_parameter(context, (*parameter).into())?,
        TypeData::ContextualSelf(_) => DiagnosticType::ContextualSelf,
        TypeData::TypeValuedMemberProjection { subject, application, member } => {
            let subject = Box::new(diagnostic_type_within(context, *subject, budget)?);
            let application = diagnostic_trait_application(context, *application, budget)?;
            let member = available_diagnostic_value(context.member_name((*member).into()))?.flatten();

            match application.zip(member) {
                Some((application, member)) => DiagnosticType::TypeValuedMember {
                    subject,
                    application,
                    member: DiagnosticName::of(member),
                },
                None => DiagnosticType::Unknown,
            }
        }
        TypeData::Tuple(elements) => DiagnosticType::Tuple(
            elements
                .iter()
                .map(|element| diagnostic_type_within(context, *element, budget))
                .collect::<Result<_, _>>()?,
        ),
        TypeData::Array { element, length } => DiagnosticType::Array {
            element: Box::new(diagnostic_type_within(context, *element, budget)?),
            length: Box::new(crate::portable_condition::constant_value(context, *length, budget)?),
        },
        TypeData::FlexibleArray(element) => {
            DiagnosticType::FlexibleArray(Box::new(diagnostic_type_within(context, *element, budget)?))
        }
        TypeData::Slice(element) => DiagnosticType::Slice(Box::new(diagnostic_type_within(context, *element, budget)?)),
        TypeData::Generator(element) => {
            DiagnosticType::Generator(Box::new(diagnostic_type_within(context, *element, budget)?))
        }
        TypeData::Nullable(value) => {
            DiagnosticType::Nullable(Box::new(diagnostic_type_within(context, *value, budget)?))
        }
        TypeData::Borrow { kind, target } => DiagnosticType::Borrow {
            kind: diagnostic_borrow_kind(*kind),
            target: Box::new(diagnostic_type_within(context, *target, budget)?),
        },
        TypeData::TraitView(application) => diagnostic_trait_application(context, *application, budget)?
            .map_or(DiagnosticType::Unknown, DiagnosticType::TraitView),
        TypeData::OwnedIndirection { storage, target } => DiagnosticType::OwnedIndirection {
            storage: match is_default_storage(context, *storage) {
                true => None,
                false => Some(Box::new(diagnostic_type_within(context, *storage, budget)?)),
            },
            target: Box::new(diagnostic_type_within(context, *target, budget)?),
        },
        TypeData::Callable(callable) => DiagnosticType::Callable {
            parameters: callable
                .parameters()
                .iter()
                .map(|parameter| {
                    Ok(bray_symbols::diagnostic_callable_parameter(
                        parameter.name(),
                        parameter.position(),
                        parameter.mode(),
                        diagnostic_type_within(context, parameter.ty(), budget)?,
                    ))
                })
                .collect::<Result<_, CheckerQueryError<C::UpstreamError>>>()?,
            variadic: callable.is_variadic(),
            result: Box::new(diagnostic_type_within(context, callable.result(), budget)?),
            constness: bray_symbols::diagnostic_callable_constness(callable.constness()),
            execution: bray_symbols::diagnostic_callable_execution(callable.execution()),
            trust: bray_symbols::diagnostic_callable_trust(callable.trust()),
            abi: bray_symbols::diagnostic_callable_abi(callable.abi()),
        },
    };

    Ok(diagnostic)
}

/// Preserves a checked borrow capability in structured diagnostics.
pub const fn diagnostic_borrow_kind(kind: bray_symbols::BorrowKind) -> bray_diagnostics::DiagnosticBorrowKind {
    match kind {
        bray_symbols::BorrowKind::Shared => bray_diagnostics::DiagnosticBorrowKind::Shared,
        bray_symbols::BorrowKind::Mutable => bray_diagnostics::DiagnosticBorrowKind::Mutable,
    }
}

/// Describes a generic parameter by its name.
pub fn diagnostic_generic_parameter<C>(
    context: &C,
    parameter: AnySymbolId,
) -> Result<DiagnosticType, CheckerQueryError<C::UpstreamError>>
where
    C: CheckerRequestContext + ?Sized,
{
    Ok(match available_diagnostic_value(context.member_name(parameter))? {
        Some(Some(name)) => DiagnosticType::TypeParameter(DiagnosticName::of(name)),
        // Only the parameter that stands for the type of a part has no name.
        Some(None) => DiagnosticType::Part,
        None => DiagnosticType::Unknown,
    })
}

/// Whether a box type leaves this storage out, because it is the default one.
pub fn is_default_storage<C>(context: &C, storage: TypeId) -> bool
where
    C: CheckerRequestContext + ?Sized,
{
    let TypeData::Named {
        definition: NamedTypeSymbolId::Struct(definition), ..
    } = *context.semantic_values().type_data(storage)
    else {
        return false;
    };

    context.available_compiler_known_symbols().provider().heap_storage_policy() == Some(definition)
}

/// Describes a trait with its type arguments as the type that names it.
pub fn diagnostic_applied_trait<C>(
    context: &C,
    application: TraitApplicationId,
) -> Result<DiagnosticType, CheckerQueryError<C::UpstreamError>>
where
    C: CheckerRequestContext + ?Sized,
{
    let described = diagnostic_trait_application(context, application, &mut { DiagnosticType::PART_LIMIT })?;

    Ok(described.map_or(DiagnosticType::Unknown, DiagnosticType::Named))
}

fn diagnostic_trait_application<C>(
    context: &C,
    application: TraitApplicationId,
    budget: &mut usize,
) -> Result<Option<DiagnosticNamedType>, CheckerQueryError<C::UpstreamError>>
where
    C: CheckerRequestContext + ?Sized,
{
    let application = context.semantic_values().trait_application_data(application);

    diagnostic_application(context, application.definition().into(), application.substitution(), budget)
}

fn diagnostic_application<C>(
    context: &C,
    definition: AnySymbolId,
    substitution: GenericSubstitutionId,
    budget: &mut usize,
) -> Result<Option<DiagnosticNamedType>, CheckerQueryError<C::UpstreamError>>
where
    C: CheckerRequestContext + ?Sized,
{
    let Some(path) = diagnostic_declaration_path(context, definition)? else {
        return Ok(None);
    };

    let arguments = diagnostic_generic_arguments(context, substitution, budget)?;

    Ok(Some(DiagnosticNamedType::new(path, arguments)))
}

pub(crate) fn diagnostic_generic_arguments<C>(
    context: &C,
    substitution: GenericSubstitutionId,
    budget: &mut usize,
) -> Result<Vec<DiagnosticTypeArgument>, CheckerQueryError<C::UpstreamError>>
where
    C: CheckerRequestContext + ?Sized,
{
    context
        .semantic_values()
        .generic_substitution_data(substitution)
        .bindings()
        .iter()
        .map(|binding| diagnostic_generic_argument(context, binding.argument(), budget))
        .collect()
}

/// Describes a generic argument in at most as many parts as `budget` has left.
pub fn diagnostic_generic_argument<C>(
    context: &C,
    argument: GenericArgument,
    budget: &mut usize,
) -> Result<DiagnosticTypeArgument, CheckerQueryError<C::UpstreamError>>
where
    C: CheckerRequestContext + ?Sized,
{
    match argument {
        GenericArgument::Type(ty) => diagnostic_type_within(context, ty, budget).map(DiagnosticTypeArgument::Type),
        GenericArgument::Constant(term) => {
            crate::portable_condition::constant_value(context, term, budget).map(DiagnosticTypeArgument::Constant)
        }
    }
}

fn diagnostic_named_representation(
    available: &AvailableCompilerKnownSymbols,
    definition: NamedTypeSymbolId,
) -> Option<DiagnosticType> {
    let NamedTypeSymbolId::Struct(definition) = definition else {
        return None;
    };

    available.symbol_representation(definition).and_then(diagnostic_representation)
}

const fn diagnostic_representation(role: RepresentationRole) -> Option<DiagnosticType> {
    match role {
        RepresentationRole::ScalarBool => Some(DiagnosticType::Boolean),
        RepresentationRole::ScalarChar => Some(DiagnosticType::Character),
        RepresentationRole::ScalarI8 => Some(DiagnosticType::I8),
        RepresentationRole::ScalarI16 => Some(DiagnosticType::I16),
        RepresentationRole::ScalarI32 => Some(DiagnosticType::I32),
        RepresentationRole::ScalarI64 => Some(DiagnosticType::I64),
        RepresentationRole::ScalarI128 => Some(DiagnosticType::I128),
        RepresentationRole::ScalarU8 => Some(DiagnosticType::U8),
        RepresentationRole::ScalarU16 => Some(DiagnosticType::U16),
        RepresentationRole::ScalarU32 => Some(DiagnosticType::U32),
        RepresentationRole::ScalarU64 => Some(DiagnosticType::U64),
        RepresentationRole::ScalarU128 => Some(DiagnosticType::U128),
        RepresentationRole::ScalarIsize => Some(DiagnosticType::Isize),
        RepresentationRole::ScalarUsize => Some(DiagnosticType::Usize),
        RepresentationRole::ScalarR16 => Some(DiagnosticType::R16),
        RepresentationRole::ScalarR32 => Some(DiagnosticType::R32),
        RepresentationRole::ScalarR64 => Some(DiagnosticType::R64),
        RepresentationRole::ScalarR128 => Some(DiagnosticType::R128),
        RepresentationRole::ScalarC32 => Some(DiagnosticType::C32),
        RepresentationRole::ScalarC64 => Some(DiagnosticType::C64),
        RepresentationRole::ScalarC128 => Some(DiagnosticType::C128),
        RepresentationRole::ScalarC256 => Some(DiagnosticType::C256),
        RepresentationRole::Unit => Some(DiagnosticType::Unit),
        RepresentationRole::Never => Some(DiagnosticType::Never),
        RepresentationRole::String => Some(DiagnosticType::String),
        RepresentationRole::RawPointer
        | RepresentationRole::FunctionPointer
        | RepresentationRole::Range
        | RepresentationRole::DevicePointer
        | RepresentationRole::Atomic
        | RepresentationRole::Uninit
        | RepresentationRole::Result
        | RepresentationRole::RunResult
        | RepresentationRole::PanicReport
        | RepresentationRole::ConversionError
        | RepresentationRole::Future
        | RepresentationRole::Task
        | RepresentationRole::BooleanTrue
        | RepresentationRole::BooleanFalse
        | RepresentationRole::UnitValue
        | RepresentationRole::NoneValue => None,
    }
}

pub(super) fn available_diagnostic_value<T, Upstream>(
    result: crate::CheckerQueryResult<T, Upstream>,
) -> Result<Option<T>, CheckerQueryError<Upstream>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(crate::CheckerQueryError::Cancelled) => Ok(None),
        Err(crate::CheckerQueryError::Upstream(error)) => Err(CheckerQueryError::Upstream(error)),
    }
}
