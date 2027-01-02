use bray_symbols::{
    CallImplementation, CallablePhaseBehaviors, CallableSignature, ConstantBinaryOperation, ConstantTermData,
    ConstantTermId, ConstantValueData, ConstantValueKind, GenericArgument, NumericDomain, PredicateDomain, TypeData,
};

use crate::{CheckerQueryError, CheckerRequestContext};

/// Instantiates the fixed numerical meaning of the ordinary requirements of numeric policies.
/// This publishes value conditions before callers perform their ordinary contract analysis.
pub fn normalize_numeric_requirements<C: CheckerRequestContext + ?Sized>(
    request: &C,
    signature: CallableSignature,
) -> Result<CallableSignature, CheckerQueryError<C::UpstreamError>> {
    let values = request.semantic_values();
    let data = values.type_data(signature.callable_type());

    let TypeData::Callable(callable) = data else {
        panic!("checked numeric contract retains its callable type");
    };

    let Some(phases) = normalize_numeric_phase_requirements(request, callable.phase_behaviors())? else {
        return Ok(signature);
    };

    let ty = values
        .intern_type(TypeData::Callable(callable.clone().with_phase_behaviors(phases)))
        .expect("checked numeric contract type belongs to its semantic store");

    let callable_type = signature.callable_type();

    signature.try_map_types(|original| {
        Ok(if original == callable_type {
            ty
        } else {
            original
        })
    })
}

/// Normalizes ordinary numeric requirements when constructing a callable contract.
/// Returns no replacement when the established phase behaviors are unchanged.
pub fn normalize_numeric_phase_requirements<C: CheckerRequestContext + ?Sized>(
    request: &C,
    phases: &CallablePhaseBehaviors,
) -> Result<Option<CallablePhaseBehaviors>, CheckerQueryError<C::UpstreamError>> {
    let values = request.semantic_values();
    let original = phases.invocation().predicate_requirements();

    let mut rewritten = None;

    for (index, requirement) in original.iter().enumerate() {
        let condition = match (requirement.domain(), requirement.condition()) {
            (PredicateDomain::Value, Some(term)) => Some(normalize_numeric_condition(request, term)?),
            _ => requirement.condition(),
        };

        let satisfied = condition.is_some_and(|term| matches!(values.constant_term_data(term),
            ConstantTermData::Value(value) if matches!(values.constant_value_data(*value).kind(), ConstantValueKind::Boolean(true))))
            && requirement.domain() == PredicateDomain::Value;

        if satisfied || condition != requirement.condition() {
            rewritten.get_or_insert_with(|| original[..index].to_vec());
        }

        if let Some(requirements) = &mut rewritten
            && !satisfied
        {
            requirements.push(requirement.with_condition(condition, requirement.domain()));
        }
    }

    let Some(requirements) = rewritten else {
        return Ok(None);
    };

    let guarantees = phases
        .deferred_execution()
        .unwrap_or_else(|| phases.invocation())
        .predicate_guarantees()
        .iter()
        .copied();

    // Callable types and phases are immutable, Arc-backed values. Retain unchanged contracts.
    Ok(Some(phases.clone().with_predicates(requirements, guarantees)))
}

/// Returns what a condition that asks for the domain of a numeric policy says about the value, and every other condition
/// as it is.
pub fn normalize_numeric_condition<C: CheckerRequestContext + ?Sized>(
    request: &C,
    original: ConstantTermId,
) -> Result<ConstantTermId, CheckerQueryError<C::UpstreamError>> {
    let values = request.semantic_values();
    let mut term = original;

    loop {
        let data = values.constant_term_data(term);

        match data {
            ConstantTermData::Typed { term: inner, .. } => term = *inner,
            ConstantTermData::Call { callable, arguments, implementation } => {
                let callable = values.callable_instance_data(*callable);
                let hook = request.implementation_hook(callable.definition().symbol())?;

                let Some(hook) = hook.filter(|hook| hook.is_available()).map(|hook| hook.hook()) else {
                    return Ok(original);
                };

                if !hook.is_numeric_domain_query() {
                    return Ok(original);
                }

                let source = match implementation {
                    Some(CallImplementation::Required(requirement)) => requirement.subject(),
                    // The methods of numbers have one implementation, for each type that its parameter stands for.
                    Some(CallImplementation::Selected(implementation)) => {
                        let implementation = values.implementation_instance_data(*implementation);
                        let substitution = values.generic_substitution_data(implementation.substitution());

                        let [binding] = substitution.bindings() else {
                            panic!("the implementation of a number method has one type parameter");
                        };

                        let GenericArgument::Type(source) = binding.argument() else {
                            panic!("the implementation of a number method is for a type");
                        };

                        source
                    }
                    // Inside of its own trait the type of the number is open.
                    None => return Ok(original),
                };

                let Some(domain) = NumericDomain::for_instance(
                    values,
                    request.available_compiler_known_symbols(),
                    *callable,
                    Some(source),
                    hook,
                    request.selected_target().machine().pointer_width_bits().get(),
                ) else {
                    // Open generic contracts retain their original query until instantiation.
                    return Ok(original);
                };

                let [argument] = arguments.as_ref() else {
                    panic!("domain query retains one source argument");
                };

                let mut argument = *argument;

                while let ConstantTermData::Typed { term, .. } = values.constant_term_data(argument) {
                    argument = *term;
                }

                let boolean = crate::representation::representation_type_for_context(
                    request,
                    bray_compiler_known::RepresentationRole::ScalarBool,
                );

                let intern = |data| {
                    values
                        .intern_constant_term(data)
                        .expect("derived numerical condition belongs to its semantic store")
                };

                let range = match domain {
                    NumericDomain::All => {
                        return Ok(intern(ConstantTermData::Value(
                            values
                                .intern_constant_value(ConstantValueData::new(
                                    boolean,
                                    ConstantValueKind::Boolean(true),
                                ))
                                .expect("derived Boolean belongs to its semantic store"),
                        )));
                    }
                    // Only NaN isn't equal to itself.
                    NumericDomain::NotNan => {
                        return Ok(intern(ConstantTermData::Binary {
                            operation: ConstantBinaryOperation::Equal,
                            left: argument,
                            right: argument,
                        }));
                    }
                    NumericDomain::Range(range) => range,
                };

                let bound = |bits| {
                    intern(ConstantTermData::Value(
                        values
                            .intern_constant_value(ConstantValueData::new(source, ConstantValueKind::Real(bits)))
                            .expect("derived real bound belongs to its semantic store"),
                    ))
                };

                let lower = intern(ConstantTermData::Binary {
                    operation: if range.minimum_inclusive {
                        ConstantBinaryOperation::GreaterOrEqual
                    } else {
                        ConstantBinaryOperation::Greater
                    },
                    left: argument,
                    right: bound(range.minimum),
                });

                let upper = intern(ConstantTermData::Binary {
                    operation: if range.maximum_inclusive {
                        ConstantBinaryOperation::LessOrEqual
                    } else {
                        ConstantBinaryOperation::Less
                    },
                    left: argument,
                    right: bound(range.maximum),
                });

                return Ok(intern(ConstantTermData::Binary {
                    operation: ConstantBinaryOperation::LogicalAnd,
                    left: lower,
                    right: upper,
                }));
            }
            _ => return Ok(original),
        }
    }
}
