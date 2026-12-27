use bray_bound_tree::{
    BoundArgument, CheckedExpressionTypes, ConversionTarget, ExpressionTypeResult, SelectedArgument, SelectedConversion,
};
use bray_diagnostics::DiagnosticName;
use bray_symbols::{CallableParameterData, CallablePosition, CallableSignature, CallableTypeData, TypeData};

use crate::typing::inference::is_never;
use crate::{CheckerQueryResult, CheckerRequestContext, CheckerUnitView};

use super::super::input::{InputMatch, match_input};
use super::super::{CallableCandidate, SelectionCallableArgumentRejection};

use super::applicability::CandidateInput;
use super::select::CallableSelectionMode;

pub(super) enum ArgumentMapping {
    Mapped {
        recovered: bool,
    },
    Rejected(SelectionCallableArgumentRejection),
}

pub(super) fn map_arguments<C>(
    request: CheckerUnitView<'_, C>,
    input: CandidateInput<'_>,
    callable: &CallableTypeData,
    candidate: &CallableCandidate,
    on_argument: &mut impl FnMut(SelectedArgument),
) -> CheckerQueryResult<ArgumentMapping, C::UpstreamError>
where
    C: CheckerRequestContext + ?Sized,
{
    let CandidateInput { types, mode, arguments, formed_views, is_final, .. } = input;
    let parameters = callable.parameters();

    let signatures = candidate.declaration_signature().map(CallableSignature::parameters);

    let defaults = candidate.defaults();
    let parameter_borrows = candidate.parameter_borrows();

    let parameter_indices = match argument_parameter_indices(arguments, parameters, callable.is_variadic()) {
        Ok(indices) => indices,
        Err(reason) => return Ok(ArgumentMapping::Rejected(reason)),
    };

    let mut supplied = vec![false; parameters.len()];
    let mut recovered = false;

    for (source_ordinal, (argument, parameter_index)) in arguments.iter().zip(parameter_indices).enumerate() {
        let actual = expression_type(types, argument.expression());

        recovered |= argument.is_recovered();

        let Some(parameter_index) = parameter_index else {
            recovered |= actual.is_recovered();

            let conversion = variadic_argument_conversion(request, actual.ty())?;

            let ordinal = super::super::capacity::selection_ordinal_u32(source_ordinal);

            on_argument(SelectedArgument::Explicit {
                expression: argument.expression(),
                parameter: None,
                ordinal,
                conversion,
                reborrow: None,
            });

            continue;
        };

        let expected = parameters[parameter_index].ty();

        let is_overload = mode == CallableSelectionMode::Overload;

        let conversion = match match_input(
            request,
            types,
            argument.expression(),
            expected,
            formed_views,
            is_overload,
            is_final,
        ) {
            InputMatch::Accepted(conversion) => conversion,
            InputMatch::Rejected(actual) => {
                let ordinal = super::super::capacity::selection_ordinal_u64(source_ordinal);

                return Ok(ArgumentMapping::Rejected(SelectionCallableArgumentRejection::Type {
                    name: argument.name().map(DiagnosticName::of),
                    ordinal,
                    expected,
                    actual,
                }));
            }
            InputMatch::Unknown => {
                recovered = true;

                SelectedConversion::new(actual.ty(), expected, ConversionTarget::Identity)
            }
        };

        supplied[parameter_index] = true;

        let parameter = signatures.map(|signatures| signatures[parameter_index].parameter());

        let Ok(ordinal) = u32::try_from(parameter_index) else {
            panic!(
                "Semantic-selection inputs do not describe the requested bound unit or operation category. in map_arguments"
            );
        };

        on_argument(SelectedArgument::Explicit {
            expression: argument.expression(),
            parameter,
            ordinal,
            conversion,
            // Nothing is lent when the argument never returns.
            reborrow: if is_never(request, actual) {
                None
            } else {
                parameter_borrows.map_or_else(
                    || match request.semantic_values().type_data(expected) {
                        TypeData::Borrow { kind, .. } => Some(*kind),
                        _ => None,
                    },
                    |borrows| borrows[parameter_index],
                )
            },
        });
    }

    let Some(signatures) = signatures else {
        if let Some(index) = supplied.iter().position(|supplied| !supplied) {
            let ordinal = super::super::capacity::selection_ordinal_u64(index);

            return Ok(ArgumentMapping::Rejected(SelectionCallableArgumentRejection::Missing {
                name: DiagnosticName::of(parameters[index].name()),
                ordinal,
                expected: parameters[index].ty(),
            }));
        }

        return Ok(ArgumentMapping::Mapped { recovered });
    };

    for (index, signature) in signatures.iter().copied().enumerate() {
        if supplied[index] {
            continue;
        }

        if mode == CallableSelectionMode::Overload {
            let ordinal = super::super::capacity::selection_ordinal_u64(index);

            return Ok(ArgumentMapping::Rejected(SelectionCallableArgumentRejection::Missing {
                name: DiagnosticName::of(parameters[index].name()),
                ordinal,
                expected: parameters[index].ty(),
            }));
        }

        let Some((_, provider)) = defaults
            .iter()
            .find(|(parameter, _)| *parameter == signature.parameter())
            .copied()
        else {
            let ordinal = super::super::capacity::selection_ordinal_u64(index);

            return Ok(ArgumentMapping::Rejected(SelectionCallableArgumentRejection::Missing {
                name: DiagnosticName::of(parameters[index].name()),
                ordinal,
                expected: parameters[index].ty(),
            }));
        };

        let Ok(ordinal) = u32::try_from(index) else {
            panic!(
                "Semantic-selection inputs do not describe the requested bound unit or operation category. in map_arguments"
            );
        };

        on_argument(SelectedArgument::Default {
            parameter: signature.parameter(),
            ordinal,
            provider,
            ty: parameters[index].ty(),
        });
    }

    Ok(ArgumentMapping::Mapped { recovered })
}

/// Returns the index of the parameter that each argument supplies, or `None` for an argument of the variadic part.
pub(crate) fn argument_parameter_indices<'call>(
    arguments: &'call [BoundArgument],
    parameters: &'call [CallableParameterData],
    variadic: bool,
) -> Result<impl Iterator<Item = Option<usize>> + 'call, SelectionCallableArgumentRejection> {
    let positional = arguments.iter().take_while(|argument| argument.name().is_none()).count();

    let index = move |source_ordinal: usize| {
        let ordinal = || super::super::capacity::selection_ordinal_u64(source_ordinal);

        let Some(name) = arguments[source_ordinal].name() else {
            if source_ordinal >= positional {
                return Err(SelectionCallableArgumentRejection::PositionalAfterNamed { ordinal: ordinal() });
            }

            return match parameters.get(source_ordinal) {
                Some(parameter) if parameter.position() == CallablePosition::PositionalOrNamed => {
                    Ok(Some(source_ordinal))
                }
                None if variadic => Ok(None),
                _ => Err(SelectionCallableArgumentRejection::PositionalUnavailable { ordinal: ordinal() }),
            };
        };

        let Some(index) = parameters
            .iter()
            .position(|parameter| parameter.name().as_str() == name.as_str())
        else {
            return Err(SelectionCallableArgumentRejection::UnknownName {
                provided: DiagnosticName::of(name),
                accepted: parameters
                    .iter()
                    .map(|parameter| DiagnosticName::of(parameter.name()))
                    .collect(),
            });
        };

        let is_repeated = index < positional
            || arguments[positional..source_ordinal]
                .iter()
                .any(|earlier| earlier.name() == Some(name));

        if is_repeated {
            return Err(SelectionCallableArgumentRejection::Duplicate {
                name: Some(DiagnosticName::of(name)),
                ordinal: ordinal(),
            });
        }

        Ok(Some(index))
    };

    for source_ordinal in 0..arguments.len() {
        index(source_ordinal)?;
    }

    Ok((0..arguments.len()).map(move |source_ordinal| index(source_ordinal).expect("every argument has a parameter")))
}

fn variadic_argument_conversion<C>(
    request: CheckerUnitView<'_, C>,
    source: bray_symbols::TypeId,
) -> CheckerQueryResult<SelectedConversion, C::UpstreamError>
where
    C: CheckerRequestContext + ?Sized,
{
    let Some(target) = super::super::operation::c_variadic_promotion_target(request, source)? else {
        return Ok(SelectedConversion::new(source, source, ConversionTarget::Identity));
    };

    Ok(SelectedConversion::new(source, target, ConversionTarget::CVariadicPromotion))
}

pub(super) fn expression_type(
    types: &CheckedExpressionTypes,
    expression: bray_bound_tree::BoundExpressionId,
) -> ExpressionTypeResult {
    types
        .expression(expression)
        .unwrap_or_else(|| panic!("call selection requires a checked type for {expression:?}"))
}
