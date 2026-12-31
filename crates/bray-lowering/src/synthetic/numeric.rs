use bray_compiler_known::ImplementationHook;
use bray_ir::{
    MirBlockKind, MirElements, MirOperand, MirOperationKind, MirPlace, MirProjectionKind, MirSourceAnchor,
    MirStorageKind, MirTargetContract, MirTerminatorKind, MirUnit, MirUnitBuilder, MirUnitId,
};
use bray_symbols::{
    AvailableCompilerKnownSymbols, CallableInstanceData, NumericTruncation, SemanticValueStore, TypeData, TypeId,
};

use crate::synthetic::integer::{IntegerPolicy, is_single_operation, single_operation};
use crate::synthetic::scalar::ScalarBody;
use crate::{EntryCheck, SyntheticLoweringError};

/// Realizes a demanded numeric policy, scalar operator, string comparison or `Ordering` method as a normal callable
/// without adding a runtime wrapper. Callers have already established its checked type constraint and ordinary input requirements.
/// `checks` are the asserted requirements of an integer operator, which its body checks, and are empty for every other
/// hook.
#[expect(
    clippy::too_many_arguments,
    reason = "numeric callable synthesis joins semantic stores, checked callable types, implementation hook, target and checks"
)]
pub fn lower_numeric_callable(
    values: &SemanticValueStore,
    symbols: &AvailableCompilerKnownSymbols,
    unit: MirUnitId,
    callable: CallableInstanceData,
    hook: ImplementationHook,
    parameters: &[TypeId],
    result: TypeId,
    target: &MirTargetContract,
    checks: &[EntryCheck],
) -> Result<MirUnit, SyntheticLoweringError> {
    let source = MirSourceAnchor::CompilerProvidedCallable(callable.definition());

    let mut builder = MirUnitBuilder::for_compiler_provided_callable(
        bray_mir_construction::MirConstructionCapability::obtain(),
        unit,
        callable.definition(),
        target.clone(),
    );

    let entry = builder
        .push_block(source.clone(), MirBlockKind::Ordinary)
        .map_err(SyntheticLoweringError::Capacity)?;

    let mut places = Vec::with_capacity(parameters.len());

    for (ordinal, ty) in (0..).zip(parameters) {
        let storage = builder
            .push_storage(source.clone(), MirStorageKind::Parameter(ordinal), *ty)
            .map_err(SyntheticLoweringError::Capacity)?;

        places.push(MirPlace::new(storage, [], *ty));
    }

    if hook.is_scalar_operator() {
        crate::synthetic::operator::lower(
            &mut builder,
            values,
            symbols,
            &source,
            entry,
            hook,
            &places,
            result,
            checks,
        )?;

        return Ok(builder.finish(entry));
    }

    if hook.is_string_comparison() {
        crate::synthetic::operator::lower_text(&mut builder, values, &source, entry, hook, &places, result)?;

        return Ok(builder.finish(entry));
    }

    if hook.is_ordering_method() {
        crate::synthetic::ordering::lower(&mut builder, values, symbols, &source, entry, hook, &places, result)?;

        return Ok(builder.finish(entry));
    }

    assert!(checks.is_empty(), "only an integer operator checks requirements in its body");

    let inputs = places
        .into_iter()
        .map(|place| {
            // The receiver of a number method is a borrow of the number. Element operations work on the borrow itself.
            let place = match *values.type_data(place.ty()) {
                TypeData::Borrow { target, .. } if !hook.is_element_operation() => {
                    place.project(MirProjectionKind::Dereference, target)
                }
                _ => place,
            };

            let ty = place.ty();

            (MirOperand::Copy(place), ty)
        })
        .collect::<Vec<_>>();

    let pointer_width = target.machine().pointer_width_bits().get();

    if hook == ImplementationHook::IntegerCheckedConvert {
        let [(value, ty)] = <[_; 1]>::try_from(inputs).expect("a checked conversion has one input");

        let representation = |ty| {
            symbols
                .type_representation(values, ty)
                .and_then(|representation| representation.integer_representation())
                .expect("a checked integer conversion converts between integer types")
        };

        let ([target, _], _) = symbols
            .result_payloads(values, result)
            .expect("a checked conversion returns a Result");

        IntegerPolicy {
            body: ScalarBody { builder: &mut builder, values, symbols, source },
            ty,
            result,
            representation: representation(ty),
            pointer_width,
        }
        .convert(entry, value, (target, representation(target)))?;

        return Ok(builder.finish(entry));
    }

    if hook == ImplementationHook::NumericSaturate {
        let [(value, ty)] = <[_; 1]>::try_from(inputs).expect("a saturating conversion has one input");

        let representation = symbols
            .type_representation(values, result)
            .and_then(|representation| representation.integer_representation())
            .expect("a saturating conversion has an integer target");

        let conversion = NumericTruncation::for_types(values, symbols, ty, result, pointer_width)
            .expect("checked numeric policy satisfies its supported scalar type constraint");

        IntegerPolicy {
            body: ScalarBody { builder: &mut builder, values, symbols, source },
            ty,
            result,
            representation,
            pointer_width,
        }
        .convert_saturating(entry, value, conversion)?;

        return Ok(builder.finish(entry));
    }

    if let Some(rule) = hook.rounding_rule() {
        let [(value, ty)] = <[_; 1]>::try_from(inputs).expect("a rounding conversion has one input");

        crate::synthetic::rounding::lower(
            ScalarBody { builder: &mut builder, values, symbols, source },
            entry,
            (value, ty),
            result,
            rule,
            pointer_width,
        )?;

        return Ok(builder.finish(entry));
    }

    if is_single_operation(hook) || hook.is_element_operation() {
        let operands = inputs.into_iter().map(|(operand, _)| operand);

        let operation = if hook.is_element_operation() {
            MirOperationKind::Elements(MirElements::new(crate::synthetic::elements::operation(hook), operands))
        } else {
            single_operation(hook, operands.collect())
        };

        let commit = builder
            .push_operation(entry, source.clone(), operation, Some(result))
            .map_err(SyntheticLoweringError::Capacity)?;

        let value = MirOperand::Value(commit.result().expect("the operation produces its typed value"));

        builder.set_terminator(entry, source, MirTerminatorKind::Return { value: Some(value) });

        return Ok(builder.finish(entry));
    }

    if hook.is_integer_arithmetic() {
        let [(left, ty), (right, _)] = <[_; 2]>::try_from(inputs).expect("integer arithmetic policy has two inputs");

        let representation = symbols
            .type_representation(values, ty)
            .and_then(|representation| representation.integer_representation())
            .expect("integer arithmetic policy holds only for integer types");

        IntegerPolicy {
            body: ScalarBody { builder: &mut builder, values, symbols, source },
            ty,
            result,
            representation,
            pointer_width,
        }
        .lower(hook, entry, left, right)?;

        return Ok(builder.finish(entry));
    }

    let input = match inputs.as_slice() {
        [] => None,
        [input] => Some(input.clone()),
        _ => panic!("checked numeric callable has zero or one input"),
    };

    let value = crate::numeric::lower_numeric_value(
        values,
        symbols,
        callable,
        hook,
        pointer_width,
        input,
        result,
        |operation, ty| {
            let commit = builder
                .push_operation(entry, source.clone(), operation, Some(ty))
                .map_err(SyntheticLoweringError::Capacity)?;

            Ok(MirOperand::Value(
                commit.result().expect("numeric operation produces its typed value"),
            ))
        },
        SyntheticLoweringError::SemanticValue,
    )?;

    builder.set_terminator(entry, source, MirTerminatorKind::Return { value: Some(value) });

    Ok(builder.finish(entry))
}
