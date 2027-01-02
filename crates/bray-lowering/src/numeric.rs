use bray_compiler_known::ImplementationHook;
use bray_ir::{MirBinaryOperator, MirImmediateValue, MirNumericConversionKind, MirOperand, MirOperationKind};
use bray_symbols::{
    AvailableCompilerKnownSymbols, CallableInstanceData, ConstantValueData, ConstantValueKind, NumericDomain,
    SemanticValueStore, TypeId,
};

pub(crate) fn can_lower_directly(
    values: &SemanticValueStore,
    callable: CallableInstanceData,
    input: Option<TypeId>,
    hook: ImplementationHook,
) -> bool {
    hook == ImplementationHook::NumericTruncate
        || values.substitution_is_concrete(callable.substitution())
            && input.is_none_or(|input| values.type_is_concrete(input))
}

#[expect(
    clippy::too_many_arguments,
    reason = "a numeric value joins semantic stores, the checked callable, its hook, target width, input and emission"
)]
pub(crate) fn lower_numeric_value<E>(
    values: &SemanticValueStore,
    symbols: &AvailableCompilerKnownSymbols,
    callable: CallableInstanceData,
    hook: ImplementationHook,
    pointer_width: u16,
    input: Option<(MirOperand, TypeId)>,
    result: TypeId,
    mut emit: impl FnMut(MirOperationKind, TypeId) -> Result<MirOperand, E>,
    value_error: impl Fn(bray_symbols::SemanticValueStoreError) -> E,
) -> Result<MirOperand, E> {
    let boolean = |value| MirOperand::Immediate {
        value: MirImmediateValue::Boolean(value),
        ty: result,
    };

    let receiver = input.as_ref().map(|(_, ty)| *ty);
    let domain = || NumericDomain::for_instance(values, symbols, callable, receiver, hook, pointer_width);

    if hook.is_numeric_support_query() {
        assert!(input.is_none(), "numeric type query has no value arguments");

        return Ok(boolean(domain().is_some()));
    }

    let Some((input, ty)) = input else {
        panic!("numeric value operation retains its one scalar input");
    };

    if hook == ImplementationHook::NumericTruncate {
        return emit(
            MirOperationKind::NumericConversion {
                kind: MirNumericConversionKind::Truncate,
                operand: input,
                contract: None,
            },
            result,
        );
    }

    let domain = domain().expect("checked numeric policy satisfies its supported scalar type constraint");

    let range = match domain {
        NumericDomain::All => return Ok(boolean(true)),
        // Only NaN isn't equal to itself.
        NumericDomain::NotNan => {
            return emit(
                MirOperationKind::Binary {
                    operator: MirBinaryOperator::Equal,
                    left: input.clone(),
                    right: input,
                },
                result,
            );
        }
        NumericDomain::Range(range) => range,
    };

    let bound = |bits| {
        values
            .intern_constant_value(ConstantValueData::new(ty, ConstantValueKind::Real(bits)))
            .map(|value| MirOperand::Constant { value, ty })
    };

    let minimum = bound(range.minimum).map_err(&value_error)?;
    let maximum = bound(range.maximum).map_err(value_error)?;

    let lower = emit(
        MirOperationKind::Binary {
            operator: if range.minimum_inclusive {
                MirBinaryOperator::GreaterThanOrEqual
            } else {
                MirBinaryOperator::GreaterThan
            },
            left: input.clone(),
            right: minimum,
        },
        result,
    )?;

    let upper = emit(
        MirOperationKind::Binary {
            operator: if range.maximum_inclusive {
                MirBinaryOperator::LessThanOrEqual
            } else {
                MirBinaryOperator::LessThan
            },
            left: input,
            right: maximum,
        },
        result,
    )?;

    emit(
        MirOperationKind::Binary {
            operator: MirBinaryOperator::BitwiseAnd,
            left: lower,
            right: upper,
        },
        result,
    )
}
