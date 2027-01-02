use std::collections::BTreeMap;
use std::sync::Arc;

use bray_binder::{BindingQueryContext, SymbolQueryProvider};
use bray_bound_tree::{
    BoundCallableTarget, BoundUnitKey, CheckedSemanticSelections, ConversionTarget, SelectedArgument,
    SelectedConstructionInput, SelectedConversion, SelectedOperation, SemanticSelection,
};
use bray_checker::contract_argument_names;
use bray_diagnostics::{DiagnosticBag, DiagnosticResult};
use bray_ir::MirPredicateReference;
use bray_lowering::{
    AssertedPostcondition, BodyChecks, ClauseCheck, EntryCheck, InvokedDeclaration, InvokedDeclarations,
    OperatorChecks, RestatedMembers, TraitMemberCall,
};
use bray_messages::FailedContractClause;
use bray_symbols::{
    BorrowKind, CallableAbi, CallableDefinitionId, CallableInstanceData, CallablePredicateContractsQuery,
    CallableSignatureQuery, CallableSymbolId, ConstantValueId, GenericOwnerId, ImplementationRequirementKey,
    PredicateSemanticSummary, SymbolOrdinal, SymbolQueryRequest, TypeData,
};

use crate::compilation::Compilation;
use crate::compilation::binder::binding_query_error;
use crate::compilation::generic_constraint::KnownConditions;
use crate::compilation::implementation::entry_checked_requirements;
use crate::compilation::operation::{restated_calls, unit_generic_constraints};
use crate::compilation::template::parameter_names;
use crate::fact::{CancellationToken, FactQueryError};

impl Compilation {
    /// Returns what the declaration of every callable that a unit invokes promises and requires, and the members of trait
    /// refinements that its calls follow.
    pub(super) fn lowering_invoked_declarations(
        &self,
        key: &BoundUnitKey,
        selections: &CheckedSemanticSelections,
        cancellation: &CancellationToken,
    ) -> Result<DiagnosticResult<(InvokedDeclarations, RestatedMembers)>, FactQueryError> {
        let context = self.binding_context(cancellation)?;
        let mut declarations = BTreeMap::new();
        let mut diagnostics = DiagnosticBag::new();
        let mut invocations = Vec::new();
        let mut restated = RestatedMembers::new();
        let mut constraints = None;

        for entry in selections.entries() {
            invocations.clear();

            selected_invocations(entry.selection(), &mut invocations);

            for index in 0..invocations.len() {
                let SelectedInvocation { callable: member, constraint: Some(dispatch) } = invocations[index] else {
                    continue;
                };

                let constraints = match &constraints {
                    Some(constraints) => constraints,
                    None => constraints.insert(unit_generic_constraints(&context, key, &mut diagnostics)?),
                };

                let called = TraitMemberCall { dispatch, member };

                if restated.contains_key(&called) {
                    continue;
                }

                let followed = restated_calls(&context, constraints, called)?;

                if !followed.is_empty() {
                    invocations.extend(followed.iter().map(|call| SelectedInvocation::direct(call.member)));

                    restated.insert(called, followed);
                }
            }

            for SelectedInvocation { callable, .. } in &invocations {
                if declarations.contains_key(callable) {
                    continue;
                }

                let declaration = callable.definition();

                let checked = context
                    .resolve_symbol_query(SymbolQueryRequest::<CallablePredicateContractsQuery>::new(
                        declaration.callable_symbol(),
                    ))
                    .map_err(binding_query_error)?;

                diagnostics.add_range(checked.diagnostics().clone());

                let mut clauses = Vec::new();

                for clause in checked
                    .value()
                    .iter()
                    .filter(|clause| clause.kind() == bray_symbols::CallableContractClauseKind::Requires)
                {
                    let Some(predicate) = clause.predicate().filter(|predicate| predicate.requires_runtime_check())
                    else {
                        continue;
                    };

                    // A call selects the clause helper of its own callable instance.
                    if let Some(check) =
                        self.clause_check(*callable, clause.ordinal(), &mut diagnostics, cancellation)?
                    {
                        clauses.push(ClauseCheck {
                            ordinal: clause.ordinal(),
                            inputs: check.inputs,
                            message: self.declared_assertion_report(
                                FailedContractClause::Requirement,
                                declaration.callable_symbol(),
                                predicate,
                                cancellation,
                            )?,
                        });
                    }
                }

                let signature = context
                    .resolve_symbol_query(SymbolQueryRequest::<CallableSignatureQuery>::new(
                        declaration.callable_symbol(),
                    ))
                    .map_err(binding_query_error)?;

                diagnostics.add_range(signature.diagnostics().clone());

                // A call selects the behavior of its callable itself.
                let (constness, behaviors) = match entry.selection() {
                    SemanticSelection::Call(call) if call.target() == BoundCallableTarget::Declaration(*callable) => {
                        (call.constness(), call.phase_behaviors().clone())
                    }
                    _ => {
                        let signature = self.resolve_callable_instance_signature(
                            &context,
                            *callable,
                            &KnownConditions::default(),
                            &mut diagnostics,
                        )?;

                        let Some(signature) = signature else {
                            continue;
                        };

                        let TypeData::Callable(callable_type) =
                            context.semantic_values().type_data(signature.callable_type())
                        else {
                            panic!("a callable signature retains its callable type");
                        };

                        (callable_type.constness(), callable_type.phase_behaviors().clone())
                    }
                };

                declarations.insert(
                    *callable,
                    InvokedDeclaration::new(
                        constness,
                        Arc::new(behaviors),
                        clauses,
                        signature.value().receiver().map(|receiver| receiver.mode()),
                    )
                    .with_caller_tracking(signature.value().tracks_caller()),
                );
            }
        }

        Ok(DiagnosticResult::new((declarations, restated), diagnostics))
    }

    /// Returns the check of one contract entry of `callable` through its Bray clause helper,
    /// with the inputs that the helper takes. Without a checked entry, the diagnostics explain
    /// why.
    fn clause_check(
        &self,
        callable: CallableInstanceData,
        ordinal: SymbolOrdinal,
        diagnostics: &mut DiagnosticBag,
        cancellation: &CancellationToken,
    ) -> Result<Option<EntryCheck>, FactQueryError> {
        let (template, errors) = self
            .declared_predicate_template(callable.definition(), ordinal, cancellation)?
            .into_parts();

        diagnostics.add_range(errors);

        Ok(template.map(|template| {
            let (inputs, result) = crate::compilation::template::clause_helper_positions(&template);

            EntryCheck {
                predicate: MirPredicateReference::Clause {
                    callable: bray_ir::MirCallableReference::new(callable, CallableAbi::Bray),
                    ordinal,
                },
                inputs: (0..inputs.len()).filter(|input| inputs[*input].is_some()).collect(),
                reads_result: result.is_some(),
                message: None,
            }
        }))
    }

    /// Returns the contract entries that a callable body checks itself: what it asserts beyond the trait member that it
    /// fulfills, and its asserted postconditions with the guards of their groups.
    pub(super) fn lowering_body_checks(
        &self,
        key: &BoundUnitKey,
        cancellation: &CancellationToken,
    ) -> Result<DiagnosticResult<Option<BodyChecks>>, FactQueryError> {
        match key.kind() {
            bray_bound_tree::BoundUnitKind::CallableBody => {}
            bray_bound_tree::BoundUnitKind::AnonymousCallable => {
                return self.anonymous_asserted_postconditions(key, cancellation);
            }
            _ => return Ok(DiagnosticResult::new(None, DiagnosticBag::new())),
        }

        let context = self.binding_context(cancellation)?;
        let symbols = self.symbol_graph()?;

        let owner = symbols
            .symbol_for_key(key.declared_owner())
            .expect("callable body retains its declaration");

        let callable = CallableSymbolId::try_from_any(owner).expect("callable body belongs to a callable");

        let (asserted, mut diagnostics) = self.asserted_postcondition_entries(callable, cancellation)?.into_parts();

        let checked = entry_checked_requirements(&context, callable).map_err(binding_query_error)?;

        if (asserted.is_empty() && checked.is_empty()) || diagnostics.has_errors() {
            return Ok(DiagnosticResult::new(None, diagnostics));
        }

        let definition = CallableDefinitionId::try_new(owner).expect("callable body belongs to a callable definition");
        let generic_owner = GenericOwnerId::try_new(owner).expect("callable is a generic owner");
        let substitution = self.own_arguments(generic_owner, key, cancellation)?;
        let instance = CallableInstanceData::new(definition, substitution);
        let mut requirements = Vec::with_capacity(checked.len());

        for (ordinal, predicate) in checked {
            let Some(check) = self.clause_check(instance, ordinal, &mut diagnostics, cancellation)? else {
                return Ok(DiagnosticResult::new(None, diagnostics));
            };

            let message =
                self.declared_assertion_report(FailedContractClause::Requirement, callable, predicate, cancellation)?;

            requirements.push(EntryCheck { message, ..check });
        }

        let mut postconditions = Vec::with_capacity(asserted.len());

        for asserted in asserted {
            let mut guards = Vec::with_capacity(asserted.guards.len());

            for guard in asserted.guards {
                let Some(guard) = self.clause_check(instance, guard, &mut diagnostics, cancellation)? else {
                    return Ok(DiagnosticResult::new(None, diagnostics));
                };

                guards.push(guard);
            }

            let Some(entry) = self.clause_check(instance, asserted.ordinal, &mut diagnostics, cancellation)? else {
                return Ok(DiagnosticResult::new(None, diagnostics));
            };

            let message = self.declared_assertion_report(
                FailedContractClause::Promise,
                callable,
                asserted.predicate,
                cancellation,
            )?;

            postconditions.push(AssertedPostcondition {
                entry: EntryCheck { message, ..entry },
                guards: guards.into(),
                is_inherited: asserted.is_inherited,
            });
        }

        let signature = context
            .resolve_symbol_query(SymbolQueryRequest::<CallableSignatureQuery>::new(callable))
            .map_err(binding_query_error)?;

        diagnostics.add_range(signature.diagnostics().iter().cloned());

        Ok(DiagnosticResult::new(
            Some(BodyChecks {
                requirements: requirements.into(),
                postconditions: postconditions.into(),
                receiver: signature.value().receiver().map(|receiver| receiver.mode()),
            }),
            diagnostics,
        ))
    }

    /// Returns the asserted postconditions of an anonymous callable body. Each
    /// entry and guard is checked through a helper over its condition and the parameters it
    /// reads.
    fn anonymous_asserted_postconditions(
        &self,
        key: &BoundUnitKey,
        cancellation: &CancellationToken,
    ) -> Result<DiagnosticResult<Option<BodyChecks>>, FactQueryError> {
        let declared = self.execution_unit_declaration(key, cancellation)?;
        let mut diagnostics = declared.diagnostics().clone();

        let anchors = declared
            .value()
            .domains()
            .iter()
            .flat_map(|domain| domain.postconditions.iter().copied())
            .collect::<Vec<_>>();

        if anchors.is_empty() || diagnostics.has_errors() {
            return Ok(DiagnosticResult::new(None, diagnostics));
        }

        let declared_types = self.declared_value_type_templates_with_cancellation(key.clone(), cancellation)?;

        let template = declared_types
            .value()
            .callable_type()
            .expect("anonymous unit owns its callable type");

        let constants = self.checked_constant_terms_for_templates_with_cancellation([template], cancellation)?;

        diagnostics.add_range(declared_types.diagnostics().iter().cloned());
        diagnostics.add_range(constants.diagnostics().iter().cloned());

        if diagnostics.has_errors() {
            return Ok(DiagnosticResult::new(None, diagnostics));
        }

        let values = self.semantic_value_store()?;
        let boolean = self.target_property_type(bray_target::TargetPropertyKind::ScalarBool)?;

        let ty = bray_checker::resolve_type_expression_template(values, template, constants.value())
            .expect("checked anonymous callable type resolves");

        let TypeData::Callable(callable) = values.type_data(ty) else {
            panic!("anonymous callable has a callable type");
        };

        let mut entries = Vec::new();

        for anchor in anchors {
            let clause = self.contract_clause_entries(Self::callable_clause_key(key, anchor), cancellation)?;

            diagnostics.add_range(clause.diagnostics().iter().cloned());

            if diagnostics.has_errors() {
                return Ok(DiagnosticResult::new(None, diagnostics));
            }

            let clause = clause.value();

            // Each check evaluates the condition over only the parameters it reads, in order,
            // and then the result.
            let check = |condition: &bray_checker::ExecutionCondition, reads_result: bool, message| {
                let read = condition.inputs();

                let (inputs, references): (Vec<_>, Vec<_>) = clause
                    .inputs
                    .iter()
                    .enumerate()
                    .filter(|(_, input)| read.iter().any(|name| name.reference() == Some(**input)))
                    .unzip();

                let term = bray_checker::execution_condition_term(values, condition, &references, boolean)?
                    .expect("checked contract entry has a portable condition");

                let types = inputs
                    .iter()
                    .map(|position| callable.parameters()[*position].ty())
                    .chain(reads_result.then_some(callable.result()))
                    .map(|target| values.intern_type(TypeData::Borrow { kind: BorrowKind::Shared, target }))
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(FactQueryError::SemanticValueStore)?;

                Ok::<_, FactQueryError>(EntryCheck {
                    predicate: MirPredicateReference::condition(term, types),
                    inputs: inputs.into(),
                    reads_result,
                    message,
                })
            };

            let guards = clause
                .entries
                .iter()
                .filter(|entry| entry.guard)
                .map(|entry| check(&entry.condition, false, None))
                .collect::<Result<Arc<[_]>, _>>()?;

            for entry in clause.entries.iter().filter(|entry| !entry.guard) {
                if entry.assertion_span().is_none() {
                    continue;
                }

                // Without a message, the check reports the condition over every parameter.
                let message = match entry.message.expect("checked contract assertion is asserted") {
                    Some(message) => message,
                    None => {
                        let term =
                            bray_checker::execution_condition_term(values, &entry.condition, &clause.inputs, boolean)?
                                .expect("checked contract entry has a portable condition");

                        self.failed_contract_report(
                            FailedContractClause::Promise,
                            term,
                            &contract_argument_names(false, &parameter_names(values, ty)),
                            cancellation,
                        )?
                    }
                };

                entries.push(AssertedPostcondition {
                    entry: check(&entry.condition, entry.condition.observes_completion_result(), Some(message))?,
                    guards: Arc::clone(&guards),
                    is_inherited: false,
                });
            }
        }

        if entries.is_empty() {
            return Ok(DiagnosticResult::new(None, diagnostics));
        }

        Ok(DiagnosticResult::new(
            Some(BodyChecks {
                requirements: Arc::default(),
                postconditions: entries.into(),
                receiver: None,
            }),
            diagnostics,
        ))
    }
}

impl Compilation {
    /// Whether `selections` call a callable value or a method of a trait view with an asserted requirement that has an
    /// error. The declaration of the requirement reports the error.
    pub(super) fn calls_recovered_requirement(selections: &CheckedSemanticSelections) -> bool {
        selections.entries().iter().any(|entry| {
            let SemanticSelection::Call(call) = entry.selection() else {
                return false;
            };

            !matches!(call.target(), BoundCallableTarget::Declaration(_))
                && call
                    .phase_behaviors()
                    .invocation()
                    .predicate_requirements()
                    .iter()
                    .any(|requirement| requirement.requires_runtime_check() && requirement.condition().is_none())
        })
    }

    /// Returns the checks of the asserted requirements of the built-in integer operators that `selections` apply. Each
    /// failed check reports what went wrong with the operation.
    pub(super) fn lowering_operator_checks(
        &self,
        unit: &bray_bound_tree::BoundUnit,
        selections: &CheckedSemanticSelections,
        cancellation: &CancellationToken,
    ) -> Result<OperatorChecks, FactQueryError> {
        let mut checks = OperatorChecks::new();

        // A condition calculates with exact integers, so its operators always have a result.
        if !unit.key().kind().uses_machine_arithmetic() {
            return Ok(checks);
        }

        let checker = self.checker_context(cancellation)?;

        for entry in selections.entries() {
            let SemanticSelection::Operation(operation) = entry.selection() else {
                continue;
            };

            let Some(bray_bound_tree::OperatorTarget::BuiltIn(operator)) = operation.operator_target() else {
                continue;
            };

            let ty = operation.operator_value_type().expect("a selected operator has its value type");

            let unary = matches!(
                unit.view().expression(entry.expression()),
                Some(bray_bound_tree::BoundExpression::Unary(_))
            );

            let std::collections::btree_map::Entry::Vacant(slot) = checks.entry((operator, unary, ty)) else {
                continue;
            };

            let entries = self.integer_operator_checks(&checker, operator, unary, ty)?;

            if !entries.is_empty() {
                slot.insert(entries);
            }
        }

        Ok(checks)
    }

    /// Returns the checks of the asserted requirements of a built-in integer operator on operands of type `ty`. Each
    /// failed check reports what went wrong with the operation.
    pub(in crate::compilation) fn integer_operator_checks(
        &self,
        checker: &crate::compilation::checker::CompilationCheckerContext<'_>,
        operator: bray_bound_tree::BoundOperator,
        unary: bool,
        ty: bray_symbols::TypeId,
    ) -> Result<Arc<[EntryCheck]>, FactQueryError> {
        const POISONED: &str = "no thread panics while it holds the operator checks";

        // Every request asks for the symbols, so that each query records that it depends on the target.
        self.available_compiler_known_symbols();

        let key = (operator, unary, ty);
        let known = self.state.operator_checks.lock().expect(POISONED).get(&key).cloned();

        if let Some(checks) = known {
            return Ok(checks);
        }

        let checks = self.find_integer_operator_checks(checker, operator, unary, ty)?;

        self.state
            .operator_checks
            .lock()
            .expect(POISONED)
            .insert(key, Arc::clone(&checks));

        Ok(checks)
    }

    fn find_integer_operator_checks(
        &self,
        checker: &crate::compilation::checker::CompilationCheckerContext<'_>,
        operator: bray_bound_tree::BoundOperator,
        unary: bool,
        ty: bray_symbols::TypeId,
    ) -> Result<Arc<[EntryCheck]>, FactQueryError> {
        let requirements = bray_checker::integer_operator_requirements(checker, operator, unary, ty)?;

        let operands = if unary {
            1
        } else {
            2
        };

        let inputs = (0..operands).collect::<Arc<[_]>>();

        requirements
            .into_iter()
            .map(|(condition, check)| {
                Ok(EntryCheck {
                    predicate: MirPredicateReference::condition(condition, vec![ty; operands]),
                    inputs: Arc::clone(&inputs),
                    reads_result: false,
                    message: Some(self.integer_check_report(checker, check, ty)?),
                })
            })
            .collect()
    }

    /// Returns the string that a failed check of the asserted contract entry `predicate` of
    /// `callable` reports: its explicit message, or otherwise its condition. A condition without
    /// a portable form, such as one that iterates a generator, has no string, so the check
    /// reports a plain assertion failure.
    fn declared_assertion_report(
        &self,
        clause: FailedContractClause,
        callable: CallableSymbolId,
        predicate: PredicateSemanticSummary,
        cancellation: &CancellationToken,
    ) -> Result<Option<ConstantValueId>, FactQueryError> {
        if let Some(message) = predicate.assertion().expect("a checked contract entry is asserted") {
            return Ok(Some(message));
        }

        let Some(condition) = predicate.condition() else {
            return Ok(None);
        };

        let (receiver, parameters) = self.declared_condition_parameters(callable, cancellation)?;

        let arguments = contract_argument_names(receiver, &parameters);

        self.failed_contract_report(clause, condition, &arguments, cancellation)
            .map(Some)
    }
}

/// A callable that a selection invokes.
#[derive(Clone, Copy)]
pub(in crate::compilation) struct SelectedInvocation {
    pub(in crate::compilation) callable: CallableInstanceData,
    /// The type and the trait that select the implementation when a trait member is called for a generic type.
    pub(in crate::compilation) constraint: Option<ImplementationRequirementKey>,
}

impl SelectedInvocation {
    const fn direct(callable: CallableInstanceData) -> Self {
        Self { callable, constraint: None }
    }
}

/// Adds the callables that a checked expression runs.
pub(in crate::compilation) fn selected_invocations(
    selection: &SemanticSelection,
    result: &mut Vec<SelectedInvocation>,
) {
    match selection {
        SemanticSelection::Call(call) => {
            if let BoundCallableTarget::Declaration(callable) = call.target() {
                result.push(SelectedInvocation {
                    callable,
                    constraint: call.resolution().trait_dispatch(),
                });
            }

            for argument in call.arguments() {
                if let SelectedArgument::Explicit { conversion, .. } = argument {
                    conversion_invocations(conversion, result);
                }
            }
        }
        SemanticSelection::Operation(operation) => {
            if let SelectedOperation::Conversion(conversion) = operation {
                conversion_invocations(conversion, result);
            } else if let Some(callable) = operation.invoked_callable() {
                result.push(SelectedInvocation {
                    callable,
                    constraint: operation.constrained_requirement(),
                });
            }

            if let SelectedOperation::Construction(construction) = operation {
                for input in construction.inputs() {
                    if let SelectedConstructionInput::Explicit { conversion, .. } = input {
                        conversion_invocations(conversion, result);
                    }
                }
            }
        }
        SemanticSelection::ScopedUse(scoped) => {
            result.extend([scoped.enter().0, scoped.exit().0].map(SelectedInvocation::direct));
        }
        SemanticSelection::Iteration(iteration) => {
            result.extend(
                [iteration.iterable(), iteration.iterator()].map(|operation| SelectedInvocation {
                    callable: operation.callable(),
                    constraint: operation.witness().is_none().then(|| operation.requirement()),
                }),
            );
        }
        SemanticSelection::Reference(_)
        | SemanticSelection::CallableReference(_)
        | SemanticSelection::StaticReference(_)
        | SemanticSelection::Propagation(_) => {}
    }
}

fn conversion_invocations(conversion: &SelectedConversion, result: &mut Vec<SelectedInvocation>) {
    if let Some(callable) = conversion.target().invoked_callable() {
        result.push(SelectedInvocation {
            callable,
            constraint: conversion.target().constrained_requirement(),
        });
    }

    if let ConversionTarget::Composite(children) = conversion.target() {
        for child in children.iter() {
            conversion_invocations(child, result);
        }
    }
}
