use hashbrown::HashMap;
use std::collections::BTreeSet;
use std::sync::Arc;

use bray_base::sorted_unique_shared_slice;
use bray_binder::{BindingQueryContext, SymbolQueryProvider};
use bray_bound_tree::{
    BodyBehaviorCall, BodyBehaviorContributions, BodyBehaviorPhase, BoundCallableTarget, BoundUnitKey,
    CheckedBodyBehavior,
};
use bray_diagnostics::{DiagnosticBag, DiagnosticResult};
use bray_symbols::{
    AnySymbolId, CallableContractsQuery, CallableExecution, CallableExecutionRequirement,
    CallableParameterDefaultQuery, CallableParameterDefaultTemplateQuery, CallableParameterDefaultValue,
    CallablePhaseBehavior, CallableSymbolId, CallableTypeData, CallableTypeTemplate, StaticSymbolId,
    StructFieldDefaultQuery, StructFieldDefaultTemplateQuery, StructFieldDefaultValue, SymbolQueryRequest, TypeData,
    TypeExpressionTemplate, UnevaluatedDefaultTemplate, UnionPayloadDefaultValue, UnionPayloadFieldDefaultQuery,
    UnionPayloadFieldDefaultTemplateQuery,
};

use super::binder::{CompilationBindingContext, bind_declared_execution_requirements, binding_query_error};
use super::state::Compilation;
use crate::compilation::{
    SemanticDataKind, SemanticQueryContext, SemanticQueryFailure, SemanticQueryViolation, SemanticSymbolCategory,
};
use crate::fact::{BatchCompletionError, BatchWork, CancellationToken, CompilationFactKey, FactQueryError};

/// What one body contributes to the behavior of the bodies that reach it.
struct BodyBehaviorBuilder {
    static_dependencies: BTreeSet<StaticSymbolId>,
    is_recovered: bool,
    diagnostics: DiagnosticBag,
    required: Vec<BoundUnitKey>,
}

/// A body that another one runs, directly or through its calls.
enum ReachedBody {
    /// The bodies that run as part of a body without a finished behavior.
    Open(Vec<BoundUnitKey>),
    /// The behavior of the body, which covers everything that it runs.
    Finished(Arc<DiagnosticResult<CheckedBodyBehavior>>),
}

impl BodyBehaviorBuilder {
    fn new(contributions: &BodyBehaviorContributions) -> Self {
        Self {
            static_dependencies: contributions.static_dependencies().iter().copied().collect(),
            is_recovered: contributions.is_recovered(),
            diagnostics: DiagnosticBag::new(),
            required: Vec::new(),
        }
    }

    fn merge_diagnostics(&mut self, diagnostics: &DiagnosticBag) {
        self.diagnostics = self.diagnostics.merged(diagnostics);
    }
}

/// Returns the members of a graph with `count` nodes that `start` leads to, itself first, level by level.
fn try_reach<E>(
    start: usize,
    count: usize,
    mut successors: impl FnMut(usize) -> Result<Vec<usize>, E>,
) -> Result<Vec<usize>, E> {
    let mut is_reached = vec![false; count];
    let mut reached = vec![start];
    let mut next = 0;

    is_reached[start] = true;

    while let Some(node) = reached.get(next).copied() {
        next += 1;

        for successor in successors(node)? {
            if !std::mem::replace(&mut is_reached[successor], true) {
                reached.push(successor);
            }
        }
    }

    Ok(reached)
}

impl Compilation {
    /// Returns normalized effects and obligations for one checked semantic body.
    pub fn body_behavior(
        &self,
        key: BoundUnitKey,
    ) -> Result<Arc<DiagnosticResult<CheckedBodyBehavior>>, FactQueryError> {
        self.body_behavior_with_cancellation(key, &self.state.cancellation)
    }

    pub(in crate::compilation) fn body_behavior_with_cancellation(
        &self,
        key: BoundUnitKey,
        cancellation: &CancellationToken,
    ) -> Result<Arc<DiagnosticResult<CheckedBodyBehavior>>, FactQueryError> {
        let mut callers = Vec::new();

        let behavior = self.unit_query(
            &self.state.checked_body_behaviors,
            CompilationFactKey::CheckedBodyBehavior(key.clone()),
            key.clone(),
            cancellation,
            |cancellation| {
                let (behavior, group_callers) = self.compute_reachable_body_behavior(&key, cancellation)?;

                callers = group_callers;

                Ok(behavior)
            },
        )?;

        // The rest of a recursion takes over the result now, while each body calls one that has it. In another order, each
        // body would look through the whole recursion again.
        for caller in callers {
            self.body_behavior_with_cancellation(caller, cancellation)?;
        }

        Ok(behavior)
    }

    /// Returns the behavior of `root`, and the other bodies that it computed it for. Each of those bodies runs `root` or
    /// one before it.
    fn compute_reachable_body_behavior(
        &self,
        root: &BoundUnitKey,
        cancellation: &CancellationToken,
    ) -> Result<(DiagnosticResult<CheckedBodyBehavior>, Vec<BoundUnitKey>), FactQueryError> {
        let binding_context = self.binding_context_for(root, cancellation)?;

        let required = self.direct_body_behavior(&binding_context, root, cancellation)?.required;

        if let Some(behavior) = self.behavior_of_recursion(root, &required, cancellation)? {
            return Ok((behavior, Vec::new()));
        }

        let group = self.body_behavior_group(&binding_context, root, required, cancellation)?;

        let root = group.binary_search(root).expect("a group contains its root");
        let mut callers = vec![Vec::new(); group.len()];
        let mut is_recovered = false;
        let mut static_dependencies = BTreeSet::new();
        let mut diagnostics = Vec::new();

        // The bodies of the group run each other, so none of them can use the finished result of another.
        try_reach(root, group.len(), |member| {
            let body = self.direct_body_behavior(&binding_context, &group[member], cancellation)?;
            let mut members = Vec::new();

            is_recovered |= body.is_recovered;
            static_dependencies.extend(body.static_dependencies);
            diagnostics.push(body.diagnostics);

            for required in body.required {
                if let Ok(required) = group.binary_search(&required) {
                    callers[required].push(member);
                    members.push(required);

                    continue;
                }

                let required = self.body_behavior_with_cancellation(required, cancellation)?;
                let behavior = required.value();

                is_recovered |= behavior.is_recovered();
                static_dependencies.extend(behavior.static_dependencies());

                // The bags share their contents.
                diagnostics.push(required.diagnostics().clone());
            }

            Ok::<_, FactQueryError>(members)
        })?;

        let callers = try_reach(root, group.len(), |member| {
            Ok::<_, FactQueryError>(std::mem::take(&mut callers[member]))
        })?;

        // The keys share their contents.
        let callers = callers.into_iter().skip(1).map(|member| group[member].clone()).collect();

        let behavior = CheckedBodyBehavior::new(is_recovered)
            .with_static_dependencies(static_dependencies)
            .with_group(group);

        let behavior = DiagnosticResult::new(behavior, DiagnosticBag::merged_all(&diagnostics));

        Ok((behavior, callers))
    }

    /// Returns the behavior of `root` from one of the bodies that it runs directly, which are `required`, when both are
    /// part of one recursion and the other one has its behavior. All bodies of a recursion run the same code.
    fn behavior_of_recursion(
        &self,
        root: &BoundUnitKey,
        required: &[BoundUnitKey],
        cancellation: &CancellationToken,
    ) -> Result<Option<DiagnosticResult<CheckedBodyBehavior>>, FactQueryError> {
        for required in required {
            if required == root || !self.state.checked_body_behaviors.is_published(required)? {
                continue;
            }

            let behavior = self.body_behavior_with_cancellation(required.clone(), cancellation)?;

            if behavior.value().group().binary_search(root).is_ok() {
                // The results share their contents.
                return Ok(Some(DiagnosticResult::clone(&behavior)));
            }
        }

        Ok(None)
    }

    /// Returns the bodies that run `root` and that `root` runs, itself included, in key order. Every other body that
    /// `root` runs has its behavior afterwards. The ones that it runs directly are `required`.
    ///
    /// The bodies are found level by level and finished from the last one that is called to the first. A query that
    /// asks for the behavior of each callee would nest as deep as the calls, and would wait for itself in a recursion.
    fn body_behavior_group(
        &self,
        binding_context: &CompilationBindingContext<'_>,
        root: &BoundUnitKey,
        required: Vec<BoundUnitKey>,
        cancellation: &CancellationToken,
    ) -> Result<Arc<[BoundUnitKey]>, FactQueryError> {
        // The plan owns its keys, which share their contents.
        let bodies = self
            .state
            .fact_runtime
            .complete_batch([root.clone()], cancellation, |key| {
                if key != root && self.state.checked_body_behaviors.is_published(key)? {
                    let finished = self.body_behavior_with_cancellation(key.clone(), cancellation)?;

                    return Ok::<_, FactQueryError>(BatchWork::leaf(ReachedBody::Finished(finished)));
                }

                // The plan owns its keys, which share their contents.
                let required = if key == root {
                    required.clone()
                } else {
                    self.direct_body_behavior(binding_context, key, cancellation)?.required
                };

                Ok(BatchWork::new(ReachedBody::Open(required.clone()), required))
            })
            .map_err(BatchCompletionError::into_fact_query_error)?;

        let positions = bodies
            .iter()
            .enumerate()
            .map(|(position, (key, _))| (key, position))
            .collect::<HashMap<_, _>>();

        let root_position = positions[root];

        let components = bray_base::strongly_connected_components([root_position], |position| {
            let required = match &bodies[position].1 {
                ReachedBody::Open(required) => required.as_slice(),
                ReachedBody::Finished(_) => &[],
            };

            required.iter().map(|key| positions[key])
        });

        // A finished body of the same group hides the bodies behind it, but knows the group.
        let finished = bodies.iter().find_map(|(_, body)| match body {
            ReachedBody::Finished(finished) => {
                let group = finished.value().group();

                group.binary_search(root).is_ok().then(|| Arc::clone(group))
            }
            ReachedBody::Open(_) => None,
        });

        let group = finished.unwrap_or_else(|| {
            let component = components
                .iter()
                .find(|component| component.contains(&root_position))
                .expect("a graph contains its root");

            sorted_unique_shared_slice(component.iter().map(|position| bodies[*position].0.clone()))
        });

        for position in components.into_iter().rev().flatten() {
            let (key, body) = &bodies[position];

            if matches!(body, ReachedBody::Open(_)) && group.binary_search(key).is_err() {
                self.body_behavior_with_cancellation(key.clone(), cancellation)?;
            }
        }

        Ok(group)
    }

    /// Returns what a body contributes by itself, and the bodies that run as part of it.
    fn direct_body_behavior(
        &self,
        binding_context: &CompilationBindingContext<'_>,
        key: &BoundUnitKey,
        cancellation: &CancellationToken,
    ) -> Result<BodyBehaviorBuilder, FactQueryError> {
        // The query owns its key, which shares its contents.
        let contributions = self.selected_body_behavior_with_cancellation(key.clone(), cancellation)?;
        let behavior = contributions.value();
        let mut builder = BodyBehaviorBuilder::new(behavior);

        for call in behavior.calls() {
            self.merge_call_behavior(binding_context, call, &mut builder)?;
        }

        for provider in behavior.defaults() {
            self.merge_default_behavior(binding_context, *provider, &mut builder)?;
        }

        Ok(builder)
    }

    /// Returns the execution requirements that the callable of a body declares, which its frame needs from the thread
    /// that runs it.
    pub(in crate::compilation) fn declared_unit_execution_requirements(
        &self,
        key: &BoundUnitKey,
        cancellation: &CancellationToken,
    ) -> Result<DiagnosticResult<BTreeSet<CallableExecutionRequirement>>, FactQueryError> {
        let binding_context = self.binding_context_for(key, cancellation)?;

        self.declared_execution_requirements(&binding_context, key, cancellation)
    }

    /// Returns the execution requirements that the callable of a body declares for running it.
    fn declared_execution_requirements(
        &self,
        binding_context: &CompilationBindingContext<'_>,
        key: &BoundUnitKey,
        cancellation: &CancellationToken,
    ) -> Result<DiagnosticResult<BTreeSet<CallableExecutionRequirement>>, FactQueryError> {
        match key.kind() {
            bray_bound_tree::BoundUnitKind::CallableBody => {
                let Some(callable) = self
                    .symbol_graph()?
                    .symbol_for_key(key.declared_owner())
                    .and_then(CallableSymbolId::try_from_any)
                else {
                    return Ok(DiagnosticResult::without_diagnostics(BTreeSet::new()));
                };

                let (requirements, diagnostics) = bind_declared_execution_requirements(binding_context, callable)
                    .map_err(binding_query_error)?
                    .into_parts();

                Ok(DiagnosticResult::new(requirements.into_iter().collect(), diagnostics))
            }
            bray_bound_tree::BoundUnitKind::AnonymousCallable => {
                let ty = self.anonymous_callable_type(key, cancellation)?;

                let values = binding_context.semantic_values();

                let TypeData::Callable(callable) = values.type_data(ty) else {
                    panic!("a lambda has a callable type: {ty:?}");
                };

                let requirements = bray_checker::declared_execution_requirements(
                    values,
                    self.available_compiler_known_symbols(),
                    callable.phase_behaviors(),
                );

                Ok(DiagnosticResult::without_diagnostics(requirements.collect()))
            }
            _ => Ok(DiagnosticResult::without_diagnostics(BTreeSet::new())),
        }
    }

    fn merge_call_behavior(
        &self,
        binding_context: &CompilationBindingContext<'_>,
        call: &BodyBehaviorCall,
        builder: &mut BodyBehaviorBuilder,
    ) -> Result<(), FactQueryError> {
        match call.target() {
            BoundCallableTarget::Declaration(instance) => {
                let callable = instance.definition().callable_symbol();
                let body = self.callable_body_key(instance.definition())?;

                if let Some(body) = body {
                    let execution = callable_execution(binding_context, callable)?;

                    if phase_executes_body(call.phase(), execution) {
                        builder.required.push(body);
                    }

                    return Ok(());
                }

                let contract = binding_context
                    .resolve_symbol_query(SymbolQueryRequest::<CallableContractsQuery>::new(
                        instance.definition().callable_symbol(),
                    ))
                    .map_err(binding_query_error)?;

                builder.merge_diagnostics(contract.diagnostics());

                if let Some(phase) = phase_behavior(contract.value(), call.phase()) {
                    builder
                        .static_dependencies
                        .extend(phase.static_dependencies().iter().map(|dependency| dependency.declaration()));
                }
            }
            BoundCallableTarget::Predicate(_) => {}
            BoundCallableTarget::Anonymous(_) => match call.anonymous_unit() {
                Some(unit) => builder.required.push(unit.clone()),
                None => builder.is_recovered = true,
            },
            BoundCallableTarget::Indirect(ty) | BoundCallableTarget::TraitView { ty, .. } => {
                let data = binding_context.semantic_values().type_data(ty);

                let TypeData::Callable(callable) = data else {
                    panic!("checked indirect invocation retains its callable type: {ty:?}");
                };

                if let Some(phase) = phase_behavior_for(callable.phase_behaviors(), call.phase()) {
                    builder
                        .static_dependencies
                        .extend(phase.static_dependencies().iter().map(|dependency| dependency.declaration()));
                }
            }
        }

        Ok(())
    }

    fn merge_default_behavior(
        &self,
        binding_context: &CompilationBindingContext<'_>,
        provider: bray_symbols::DefaultValueProvider,
        builder: &mut BodyBehaviorBuilder,
    ) -> Result<(), FactQueryError> {
        match provider {
            bray_symbols::DefaultValueProvider::CallableParameter(provider) => {
                let subject = runtime_default_subject(binding_context, provider.into())?;

                let AnySymbolId::CallableParameter(owner) = subject else {
                    return Err(SemanticQueryFailure::contract(
                        SemanticQueryContext::Symbol(subject),
                        SemanticQueryViolation::UnexpectedSymbolKind {
                            expected: SemanticSymbolCategory::CallableParameter,
                            actual: subject.kind(),
                        },
                    )
                    .into());
                };

                let template = binding_context
                    .resolve_symbol_query(SymbolQueryRequest::<CallableParameterDefaultTemplateQuery>::new(owner))
                    .map_err(binding_query_error)?;

                builder.merge_diagnostics(template.diagnostics());

                if self.queue_source_default(provider.into(), template.value(), builder)? {
                    return Ok(());
                }

                let default = binding_context
                    .resolve_symbol_query(SymbolQueryRequest::<CallableParameterDefaultQuery>::new(owner))
                    .map_err(binding_query_error)?;

                builder.merge_diagnostics(default.diagnostics());

                match default.value().value() {
                    CallableParameterDefaultValue::Valid(surface) => {
                        builder.static_dependencies.extend(surface.behavior().static_dependencies());
                    }
                    CallableParameterDefaultValue::Error(_) => builder.is_recovered = true,
                }
            }
            bray_symbols::DefaultValueProvider::StructField(provider) => {
                let subject = runtime_default_subject(binding_context, provider.into())?;

                let AnySymbolId::StructField(owner) = subject else {
                    return Err(SemanticQueryFailure::contract(
                        SemanticQueryContext::Symbol(subject),
                        SemanticQueryViolation::UnexpectedSymbolKind {
                            expected: SemanticSymbolCategory::StructField,
                            actual: subject.kind(),
                        },
                    )
                    .into());
                };

                let template = binding_context
                    .resolve_symbol_query(SymbolQueryRequest::<StructFieldDefaultTemplateQuery>::new(owner))
                    .map_err(binding_query_error)?;

                builder.merge_diagnostics(template.diagnostics());

                if self.queue_source_default(provider.into(), template.value(), builder)? {
                    return Ok(());
                }

                let default = binding_context
                    .resolve_symbol_query(SymbolQueryRequest::<StructFieldDefaultQuery>::new(owner))
                    .map_err(binding_query_error)?;

                builder.merge_diagnostics(default.diagnostics());

                match default.value().value() {
                    StructFieldDefaultValue::Valid(surface) => {
                        builder.static_dependencies.extend(surface.behavior().static_dependencies());
                    }
                    StructFieldDefaultValue::Error(_) => builder.is_recovered = true,
                }
            }
            bray_symbols::DefaultValueProvider::UnionPayload(provider) => {
                let subject = runtime_default_subject(binding_context, provider.into())?;

                let AnySymbolId::UnionPayloadField(owner) = subject else {
                    return Err(SemanticQueryFailure::contract(
                        SemanticQueryContext::Symbol(subject),
                        SemanticQueryViolation::UnexpectedSymbolKind {
                            expected: SemanticSymbolCategory::UnionPayloadField,
                            actual: subject.kind(),
                        },
                    )
                    .into());
                };

                let template = binding_context
                    .resolve_symbol_query(SymbolQueryRequest::<UnionPayloadFieldDefaultTemplateQuery>::new(owner))
                    .map_err(binding_query_error)?;

                builder.merge_diagnostics(template.diagnostics());

                if self.queue_source_default(provider.into(), template.value(), builder)? {
                    return Ok(());
                }

                let default = binding_context
                    .resolve_symbol_query(SymbolQueryRequest::<UnionPayloadFieldDefaultQuery>::new(owner))
                    .map_err(binding_query_error)?;

                builder.merge_diagnostics(default.diagnostics());

                match default.value().value() {
                    UnionPayloadDefaultValue::Valid(surface) => {
                        builder.static_dependencies.extend(surface.behavior().static_dependencies());
                    }
                    UnionPayloadDefaultValue::Error(_) => builder.is_recovered = true,
                }
            }
        }

        Ok(())
    }

    fn queue_source_default(
        &self,
        provider: AnySymbolId,
        template: &UnevaluatedDefaultTemplate,
        builder: &mut BodyBehaviorBuilder,
    ) -> Result<bool, FactQueryError> {
        match template {
            UnevaluatedDefaultTemplate::Present(expression) => {
                builder
                    .required
                    .push(self.source_runtime_default_key(provider, expression.syntax())?);

                Ok(true)
            }
            UnevaluatedDefaultTemplate::Absent => {
                builder.is_recovered = true;

                Ok(true)
            }
            UnevaluatedDefaultTemplate::Resolved => Ok(false),
        }
    }
}

fn runtime_default_subject(
    binding_context: &CompilationBindingContext<'_>,
    provider: AnySymbolId,
) -> Result<AnySymbolId, FactQueryError> {
    binding_context
        .runtime_default_subject(provider)
        .map_err(binding_query_error)?
        .ok_or_else(|| {
            SemanticQueryFailure::contract(
                SemanticQueryContext::Symbol(provider),
                SemanticQueryViolation::Missing(SemanticDataKind::Symbol),
            )
            .into()
        })
}

fn callable_execution(
    binding_context: &CompilationBindingContext<'_>,
    callable: CallableSymbolId,
) -> Result<CallableExecution, FactQueryError> {
    declared_callable(
        binding_context,
        callable,
        CallableTypeTemplate::execution,
        CallableTypeData::execution,
    )
}

/// Returns the ABI that a callable declares.
pub(in crate::compilation) fn callable_abi(
    binding_context: &CompilationBindingContext<'_>,
    callable: CallableSymbolId,
) -> Result<bray_symbols::CallableAbi, FactQueryError> {
    declared_callable(binding_context, callable, CallableTypeTemplate::abi, CallableTypeData::abi)
}

fn declared_callable<T>(
    binding_context: &CompilationBindingContext<'_>,
    callable: CallableSymbolId,
    template: impl FnOnce(&CallableTypeTemplate) -> T,
    resolved: impl FnOnce(&CallableTypeData) -> T,
) -> Result<T, FactQueryError> {
    let signature = binding_context
        .resolve_symbol_query(SymbolQueryRequest::<bray_symbols::CallableSignatureQuery>::new(callable))
        .map_err(binding_query_error)?;

    match signature.value().callable_type() {
        TypeExpressionTemplate::Callable(callable) => Ok(template(callable)),
        TypeExpressionTemplate::Resolved(ty) => {
            let data = binding_context.semantic_values().type_data(*ty);

            match data {
                TypeData::Callable(callable) => Ok(resolved(callable)),
                _ => Err(SemanticQueryFailure::contract(
                    SemanticQueryContext::Type(*ty),
                    SemanticQueryViolation::Unsupported(SemanticDataKind::CallableSignature),
                )
                .into()),
            }
        }
        _ => Err(SemanticQueryFailure::contract(
            SemanticQueryContext::Symbol(callable.into_any()),
            SemanticQueryViolation::Unsupported(SemanticDataKind::CallableSignature),
        )
        .into()),
    }
}

const fn phase_executes_body(phase: BodyBehaviorPhase, execution: CallableExecution) -> bool {
    matches!(
        (phase, execution),
        (BodyBehaviorPhase::Invocation, CallableExecution::Synchronous)
            | (
                BodyBehaviorPhase::DeferredExecution | BodyBehaviorPhase::StartedExecution,
                CallableExecution::Asynchronous
            )
    )
}

fn phase_behavior(
    contract: &bray_symbols::CallableContractSet,
    phase: BodyBehaviorPhase,
) -> Option<&CallablePhaseBehavior> {
    phase_behavior_for(contract.phase_behaviors(), phase)
}

fn phase_behavior_for(
    behaviors: &bray_symbols::CallablePhaseBehaviors,
    phase: BodyBehaviorPhase,
) -> Option<&CallablePhaseBehavior> {
    match phase {
        BodyBehaviorPhase::Invocation => Some(behaviors.invocation()),
        BodyBehaviorPhase::DeferredExecution | BodyBehaviorPhase::StartedExecution => behaviors.deferred_execution(),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use bray_compiler_known::ImplementationHook;
    use bray_diagnostics::{DiagnosticBag, DiagnosticKind};

    use bray_symbols::ProductKind;

    use super::Compilation;
    use crate::WorkerBudget;
    use crate::test_support::{
        AWAIT_IN_SYNCHRONOUS_CALLABLE_SOURCE, SAME_THREAD_ASYNC_REQUIREMENT_SOURCE, compilation,
        compilation_with_sources_product_and_worker_budget, diagnostic_source_fragments, source_callable_body_key,
    };

    #[test]
    fn body_behavior_is_demanded_lazily_and_published_once() {
        let compilation = callable_compilation("");
        let key = source_callable_body_key(&compilation);

        assert_eq!(compilation.state.checked_body_behaviors.is_published(&key), Ok(false));

        let first = compilation
            .body_behavior(key.clone())
            .unwrap_or_else(|error| panic!("body behavior must be available: {error:?}"));

        let second = compilation
            .body_behavior(key.clone())
            .unwrap_or_else(|error| panic!("body behavior must remain available: {error:?}"));

        assert!(Arc::ptr_eq(&first, &second));

        assert_eq!(compilation.state.checked_body_behaviors.is_published(&key), Ok(true));
    }

    #[test]
    fn recursive_calls_converge_to_one_body_behavior_summary() {
        let compilation = callable_compilation("    recurse();\n");
        let key = source_callable_body_key(&compilation);

        let behavior = compilation
            .body_behavior(key)
            .unwrap_or_else(|error| panic!("recursive behavior must converge: {error:?}"));

        assert!(behavior.diagnostics().is_empty());
        assert!(!behavior.value().is_recovered());
    }

    #[test]
    fn body_behavior_is_the_same_with_any_number_of_workers() {
        let source = r#"
            trusted module app;

            static First: i32 = 1;
            static Second: i32 = 2;

            func main()
            {
                left();
                right();
            }

            func left()
            {
                _ = Second;
                first_native();
                shared();
            }

            func right()
            {
                second_native();
                shared();
            }

            func shared()
            {
                _ = First;
                left();
            }

            @abi(c)
            extern func second_native() requires(second_missing());

            @abi(c)
            extern func first_native() requires(first_missing());
        "#;

        let [serial, parallel] = [1, 4].map(|workers| {
            let compilation = compilation_with_sources_product_and_worker_budget(
                &[source],
                ProductKind::Library,
                WorkerBudget::new(workers).expect("fixture worker budget must be valid"),
            );

            let behavior = compilation
                .body_behavior(source_callable_body_key(&compilation))
                .unwrap_or_else(|error| panic!("body behavior must summarize: {error:?}"));

            (
                behavior.value().static_dependencies().to_vec(),
                behavior
                    .diagnostics()
                    .iter()
                    .flat_map(|diagnostic| {
                        diagnostic_source_fragments(&compilation, &DiagnosticBag::single(diagnostic.clone()))
                    })
                    .map(|(_, text)| text)
                    .collect::<Vec<_>>(),
            )
        });

        assert_eq!(serial.0.len(), 2);

        // The order follows the calls, which is the opposite of the order of the declarations here.
        assert_eq!(serial.1, ["first_missing", "second_missing"]);

        assert_eq!(serial, parallel);
    }

    #[test]
    fn body_behavior_does_not_depend_on_which_body_is_asked_for_first() {
        const NAMES: [&str; 5] = ["main", "left", "right", "shared", "leaf"];

        let source = r#"
            trusted module app;

            static First: i32 = 1;
            static Second: i32 = 2;
            static Third: i32 = 3;

            func main()
            {
                left();
            }

            func left()
            {
                _ = First;
                shared();
                right();
            }

            func right()
            {
                _ = Second;
                left();
            }

            func shared()
            {
                leaf();
                first_native();
                right();
            }

            func leaf()
            {
                _ = Third;
                second_native();
            }

            @abi(c)
            extern func first_native() requires(first_missing());

            @abi(c)
            extern func second_native() requires(second_missing());
        "#;

        let behaviors = |first: usize| {
            let compilation = compilation(source);
            let mut behaviors = std::collections::BTreeMap::new();

            for offset in 0..NAMES.len() {
                let name = NAMES[(first + offset) % NAMES.len()];
                let key = crate::test_support::source_function_body_key(&compilation, name);

                let behavior = compilation
                    .body_behavior(key)
                    .unwrap_or_else(|error| panic!("body behavior must summarize: {error:?}"));

                let failures = behavior
                    .diagnostics()
                    .iter()
                    .flat_map(|diagnostic| {
                        diagnostic_source_fragments(&compilation, &DiagnosticBag::single(diagnostic.clone()))
                    })
                    .map(|(_, text)| text)
                    .collect::<Vec<_>>();

                behaviors.insert(
                    name,
                    (
                        behavior.value().static_dependencies().len(),
                        behavior.value().group().len(),
                        failures,
                    ),
                );
            }

            // The bodies behind a recursion are shared too.
            let leaf = crate::test_support::source_function_body_key(&compilation, "leaf");

            assert_eq!(compilation.state.checked_body_behaviors.is_published(&leaf), Ok(true));

            behaviors
        };

        let expected = behaviors(0);

        assert_eq!(
            expected.values().map(|(statics, ..)| *statics).collect::<Vec<_>>(),
            [1, 3, 3, 3, 3]
        );

        assert_eq!(
            expected.values().map(|(_, group, _)| *group).collect::<Vec<_>>(),
            [1, 3, 1, 3, 3]
        );

        assert_eq!(expected["main"].2, ["first_missing", "second_missing"]);

        for first in 1..NAMES.len() {
            assert_eq!(behaviors(first), expected);
        }
    }

    #[test]
    fn body_behavior_does_not_republish_body_semantic_diagnostics() {
        let compilation = compilation(AWAIT_IN_SYNCHRONOUS_CALLABLE_SOURCE);

        let key = source_callable_body_key(&compilation);

        let behavior = compilation
            .body_behavior(key.clone())
            .unwrap_or_else(|error| panic!("body behavior must publish: {error:?}"));

        let body = compilation
            .semantic_selections(key)
            .unwrap_or_else(|error| panic!("semantic selections must publish: {error:?}"));

        assert!(behavior.diagnostics().is_empty());

        assert_eq!(
            body.diagnostics()
                .by_kind(DiagnosticKind::CheckingAwaitOutsideAsyncCallable)
                .count(),
            1
        );
    }

    #[test]
    fn bodies_keep_the_execution_requirements_that_they_declare() {
        let compilation = compilation(SAME_THREAD_ASYNC_REQUIREMENT_SOURCE);

        assert_body_execution_requirement(&compilation, ImplementationHook::SameThreadExecution);
    }

    #[test]
    fn bodies_do_not_take_the_execution_requirements_of_their_calls() {
        let compilation = compilation(
            r#"
            module app;

            func caller()
            {
                wait();
            }

            func wait()
                requires(same_thread_execution()) {}
        "#,
        );

        let key = crate::test_support::source_function_body_key(&compilation, "caller");

        let declared = compilation
            .declared_unit_execution_requirements(&key, &compilation.state.cancellation)
            .unwrap_or_else(|error| panic!("declared execution requirements must bind: {error:?}"));

        assert!(declared.value().is_empty());
        assert!(!compilation.check_diagnostics().has_errors());
    }

    /// Asserts that the only source callable summarizes its behavior without diagnostics or recovery.
    #[track_caller]
    fn assert_unrecovered_behavior(compilation: &Compilation) {
        let behavior = compilation
            .body_behavior(source_callable_body_key(compilation))
            .unwrap_or_else(|error| panic!("body behavior must summarize: {error:?}"));

        assert!(behavior.diagnostics().is_empty());
        assert!(!behavior.value().is_recovered());
    }

    #[test]
    fn source_runtime_defaults_participate_without_eager_default_queries() {
        let compilation = compilation(
            r#"
            module app;

            func invoke()
            {
                configured();
            }

            func configured(value: i32 = default_value()) {}

            func default_value() -> i32
            {
                return 1;
            }
        "#,
        );

        assert_unrecovered_behavior(&compilation);
    }

    #[test]
    fn indirect_calls_use_the_callable_type_contract_without_recovery() {
        let compilation = compilation(
            r#"
            module app;

            func apply(op: func(pos value: i32) -> i32, value: i32) -> i32
            {
                return op(value);
            }
        "#,
        );

        assert_unrecovered_behavior(&compilation);
    }

    #[test]
    fn recursive_runtime_defaults_converge_without_query_cycles() {
        let compilation = compilation(
            r#"
            module app;

            func main()
            {
                recurse();
            }

            func recurse(value: i32 = recurse()) -> i32
            {
                return value;
            }
        "#,
        );

        assert_unrecovered_behavior(&compilation);
    }

    #[test]
    fn imported_bray_wrappers_do_not_propagate_implementation_capabilities() {
        // A Bray body owns its uses clause under every callable ABI.
        for wrapper in ["wrapper", "native_abi_wrapper"] {
            let compilation = imported_trust_compilation(&format!(
                "module app;\nusing example.trust.dependency;\nfunc main() -> i32 {{ return example.trust.dependency.{wrapper}(); }}\n"
            ));

            let diagnostics = compilation.check_diagnostics();

            assert!(diagnostics.is_empty(), "{wrapper}: {diagnostics:?}");
        }
    }

    #[test]
    fn compiler_known_bray_storage_owns_implementation_capabilities() {
        let compilation = compilation("module app;\nfunc main() { let value: box i32 = box(7); }\n");

        let diagnostics = compilation.check_diagnostics();

        assert!(!diagnostics.has_errors(), "{diagnostics:?}");
    }

    #[test]
    fn imported_foreign_calls_still_require_direct_trusted_authority() {
        for (declaration, expected) in [
            (
                "func main()",
                Some(DiagnosticKind::CheckingTrustedCapabilityRequiresTrustedCallable),
            ),
            ("trusted func main()", Some(DiagnosticKind::CheckingUndeclaredTrustedCapability)),
            ("trusted func main() uses(foreign_call)", None),
        ] {
            let compilation = imported_trust_compilation(&format!(
                "trusted module app;\nusing example.trust.dependency;\ntrusted predicate witnessed();\n{declaration} {{ _ = trusted example.trust.dependency.native_call(); }}\n"
            ));

            let diagnostics = compilation.check_diagnostics();

            assert_eq!(
                crate::test_support::diagnostic_kinds(diagnostics),
                expected.into_iter().collect::<Vec<_>>(),
                "{declaration}: {diagnostics:?}"
            );
        }
    }

    #[test]
    fn intrinsic_calls_still_require_direct_trusted_authority() {
        for (declaration, expected) in [
            (
                "func main()",
                Some(DiagnosticKind::CheckingTrustedCapabilityRequiresTrustedCallable),
            ),
            ("trusted func main()", Some(DiagnosticKind::CheckingUndeclaredTrustedCapability)),
            ("trusted func main() uses(manual_alloc)", None),
        ] {
            let compilation = compilation(&format!(
                r#"trusted module app;

using core.memory;
trusted predicate witnessed();
{declaration} {{ _ = trusted core.memory.allocate(bytes = 0, align = 1); }}
"#
            ));

            let diagnostics = compilation.check_diagnostics();

            assert_eq!(
                crate::test_support::diagnostic_kinds(diagnostics),
                expected.into_iter().collect::<Vec<_>>(),
                "{declaration}: {diagnostics:?}"
            );
        }
    }

    fn imported_trust_compilation(source: &str) -> Compilation {
        use crate::{
            CompilationOptions, CompilationRequest, DependencyInterfaceInput, PackageInterfaceExportRequest,
            SelectedTarget, WorkerBudget,
        };

        use bray_package_interface::{
            InterfaceLanguageRevision, InterfaceProductIdentity, InterfaceProductKind, PackageInterfaceIdentity,
            encode_package_interface,
        };

        use bray_symbols::{NativeLinkKind, NativeLinkRequirement, PackageIdentity, ProductKind};

        let library_source = r#"trusted module dependency;
@link(name = "native")
@symbol(name = "native_call")
@abi(c)
extern trusted func native_call() -> i32 uses(foreign_call);

trusted func wrapper() -> i32 uses(foreign_call)
{
    return trusted native_call();
}

@abi(c)
trusted func native_abi_wrapper() -> i32 uses(foreign_call)
{
    return trusted native_call();
}
"#;

        let package = PackageIdentity::try_new("example.trust").expect("fixture package identity must be valid");

        let product =
            InterfaceProductIdentity::try_new("library").expect("fixture interface product identity must be valid");

        let identity = PackageInterfaceIdentity::try_new(
            package.clone(),
            crate::test_support::package_version(),
            product.clone(),
            InterfaceProductKind::Library,
            "public",
        )
        .expect("fixture package interface identity must be valid");

        let options = CompilationOptions::new(WorkerBudget::serial(), ProductKind::Library, SelectedTarget::baseline())
            .with_native_link_inputs([NativeLinkRequirement::new(
                bray_base::NonEmptySharedStr::try_new("native").expect("fixture non empty shared str must be valid"),
                NativeLinkKind::Dynamic,
            )]);

        let request = CompilationRequest::with_options(
            package.clone(),
            vec![crate::test_support::source_input(library_source, 0)],
            options,
        )
        .with_package_interface_export(PackageInterfaceExportRequest::new(identity, InterfaceLanguageRevision::new(0)));

        let library = Compilation::load(request);
        let diagnostics = library.check_diagnostics();

        assert!(diagnostics.is_empty(), "library: {diagnostics:?}");

        let bundle = library
            .package_interface_export_bundle()
            .expect("fixture `package_interface_export_bundle` call must succeed")
            .as_ref()
            .expect("fixture optional value must be present");

        let encoded = encode_package_interface(bundle).expect("fixture package interface must encode");

        let dependency = DependencyInterfaceInput::new(
            package,
            product,
            "trust.brayi",
            encoded.shared_bytes(),
            InterfaceLanguageRevision::new(0),
        );

        crate::test_support::compilation_with_dependencies(source, [dependency])
    }

    #[test]
    fn async_body_behavior_is_deferred_until_direct_await() {
        let invoked = async_caller_compilation("    delayed();\n");
        let invoked_key = source_callable_body_key(&invoked);

        assert_uses_no_capability(&invoked, invoked_key);

        let awaited = async_caller_compilation("    await delayed();\n");
        let awaited_key = source_callable_body_key(&awaited);

        assert_uses_no_capability(&awaited, awaited_key);
    }

    #[test]
    fn async_anonymous_body_behavior_is_deferred_until_direct_await() {
        let invoked = async_anonymous_caller_compilation(false);
        let invoked_key = source_callable_body_key(&invoked);

        assert_uses_no_capability(&invoked, invoked_key);

        let awaited = async_anonymous_caller_compilation(true);
        let awaited_key = source_callable_body_key(&awaited);

        assert_uses_no_capability(&awaited, awaited_key);
    }

    fn callable_compilation(body: &str) -> Compilation {
        compilation(&format!("module app;\nfunc recurse()\n{{\n{body}}}\n"))
    }

    fn async_caller_compilation(body: &str) -> Compilation {
        compilation(&format!(
            r#"
                trusted module app;
                trusted async func caller()
                {{
                {body}}}
                trusted async func delayed()
                    uses(foreign_call)
                {{
                }}
            "#,
            body = body,
        ))
    }

    fn async_anonymous_caller_compilation(awaited: bool) -> Compilation {
        let expression = if awaited {
            "    await trusted async lambda()\n"
        } else {
            "    trusted async lambda()\n"
        };

        compilation(&format!(
            r#"
                trusted module app;
                trusted async func caller()
                {{
                {expression}    {{
                        await delayed();
                    }}();
                }}
                trusted async func delayed()
                    uses(foreign_call)
                {{
                }}
            "#,
            expression = expression,
        ))
    }

    /// Asserts that a caller of a Bray body doesn't use the capabilities that the body lists.
    fn assert_uses_no_capability(compilation: &Compilation, key: bray_bound_tree::BoundUnitKey) {
        let lowered = compilation
            .lowered_unit(key)
            .unwrap_or_else(|error| panic!("the caller lowers: {error:?}"));

        assert!(
            !lowered.diagnostics().iter().any(|diagnostic| matches!(
                diagnostic.kind(),
                DiagnosticKind::CheckingUndeclaredTrustedCapability
                    | DiagnosticKind::CheckingTrustedCapabilityRequiresTrustedCallable
            )),
            "{:?}",
            lowered.diagnostics()
        );
    }

    fn assert_body_execution_requirement(compilation: &Compilation, expected: ImplementationHook) {
        let declared = compilation
            .declared_unit_execution_requirements(
                &source_callable_body_key(compilation),
                &compilation.state.cancellation,
            )
            .unwrap_or_else(|error| panic!("declared execution requirements must bind: {error:?}"));

        let [requirement] = declared.value().iter().collect::<Vec<_>>()[..] else {
            panic!("body must retain one execution requirement");
        };

        assert_eq!(
            compilation
                .available_compiler_known_symbols()
                .symbol_implementation(requirement.declaration()),
            Some(expected)
        );
    }
}
