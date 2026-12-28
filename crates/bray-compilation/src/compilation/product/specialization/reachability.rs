use std::collections::BTreeMap;
use std::sync::Arc;

use bray_codegen::{CodegenInstance, CodegenInstanceDependency, CodegenInstanceKey, CodegenReachability};
use bray_runtime_interface::ExecutionLaneRequirement;

use super::instance::ConcreteCodegenInstance;
use crate::fact::{CancellationToken, FactQueryError};

pub(in crate::compilation::product) struct ConcreteCodegenReachability {
    execution_requirements: BTreeMap<CodegenInstanceKey, &'static [ExecutionLaneRequirement]>,
    cancellation_free: std::collections::BTreeSet<CodegenInstanceKey>,
    graph: CodegenReachability,
    instances: BTreeMap<CodegenInstanceKey, ConcreteCodegenInstance>,
    demands: Arc<[crate::compilation::product::codegen::NativeDemand]>,
    selected_native: BTreeMap<CodegenInstanceKey, crate::compilation::product::codegen::reuse::SelectedNativeUnit>,
}

type ConcreteReachabilityParts = (
    CodegenReachability,
    BTreeMap<CodegenInstanceKey, ConcreteCodegenInstance>,
    Arc<[crate::compilation::product::codegen::NativeDemand]>,
    BTreeMap<CodegenInstanceKey, crate::compilation::product::codegen::reuse::SelectedNativeUnit>,
);

impl ConcreteCodegenReachability {
    pub(in crate::compilation::product) fn new(
        execution_requirements: BTreeMap<CodegenInstanceKey, &'static [ExecutionLaneRequirement]>,
        cancellation_free: std::collections::BTreeSet<CodegenInstanceKey>,
        graph: CodegenReachability,
        instances: BTreeMap<CodegenInstanceKey, ConcreteCodegenInstance>,
        demands: impl Into<Arc<[crate::compilation::product::codegen::NativeDemand]>>,
        selected_native: BTreeMap<CodegenInstanceKey, crate::compilation::product::codegen::reuse::SelectedNativeUnit>,
    ) -> Self {
        Self {
            execution_requirements,
            cancellation_free,
            graph,
            instances,
            demands: demands.into(),
            selected_native,
        }
    }

    pub(in crate::compilation::product) fn execution_requirements(
        &self,
        key: &CodegenInstanceKey,
    ) -> Option<&'static [ExecutionLaneRequirement]> {
        self.execution_requirements.get(key).copied()
    }

    /// Lanes required by one reachable instance's frame operations and, for a
    /// generated lifecycle helper, by the invocations it selects.
    pub(in crate::compilation::product) fn instance_lanes<'a>(
        &'a self,
        instance: &'a bray_codegen::CodegenInstance,
    ) -> impl Iterator<Item = ExecutionLaneRequirement> + 'a {
        let frames = instance
            .mir()
            .frame_descriptor()
            .into_iter()
            .flat_map(|frame| frame.states())
            .flat_map(|state| state.retention().operation_requirements().iter().copied());

        frames.chain(self.execution_requirements(instance.key())).flatten().copied()
    }

    /// Returns the lanes that each function and all code it reaches can require. A function without any has no entry.
    pub(in crate::compilation::product) fn reachable_lanes(
        &self,
        cancellation: &CancellationToken,
    ) -> Result<BTreeMap<CodegenInstanceKey, &'static [ExecutionLaneRequirement]>, FactQueryError> {
        let graph = self.graph();

        let lanes = self.with_reachable_code(
            graph
                .instances()
                .iter()
                .map(CodegenInstance::key)
                .chain(graph.external_instances()),
            |key| -> Result<_, FactQueryError> {
                cancellation.check()?;

                Ok(match (self.selected_native(key), graph.instance(key)) {
                    (Some(selected), _) => selected.lanes,
                    (None, Some(instance)) => ExecutionLaneRequirement::set(self.instance_lanes(instance)),
                    (None, None) => &[],
                })
            },
            |lanes, others| *lanes = ExecutionLaneRequirement::set(lanes.iter().chain(*others).copied()),
        )?;

        Ok(lanes
            .into_iter()
            .filter(|(_, lanes)| !lanes.is_empty())
            .map(|(key, lanes)| (key.clone(), *lanes))
            .collect())
    }

    /// Combines what `direct` returns for each root with what it returns for all code that the root reaches.
    ///
    /// `include` adds the result of a callee to that of its caller. Functions that call each other share one result.
    pub(in crate::compilation::product) fn with_reachable_code<'a, T, E>(
        &'a self,
        roots: impl IntoIterator<Item = &'a CodegenInstanceKey>,
        mut direct: impl FnMut(&'a CodegenInstanceKey) -> Result<T, E>,
        include: impl Fn(&mut T, &T),
    ) -> Result<BTreeMap<&'a CodegenInstanceKey, Arc<T>>, E> {
        let callees = |key: &CodegenInstanceKey| {
            self.graph
                .instance(key)
                .into_iter()
                .flat_map(CodegenInstance::dependencies)
                .map(CodegenInstanceDependency::instance)
        };

        let mut results = BTreeMap::<_, Arc<T>>::new();

        // Callers come before callees, so the reverse order has the result of each callee ready.
        for component in bray_base::strongly_connected_components(roots, callees).into_iter().rev() {
            let mut members = component.iter();
            let first = members.next().expect("a component has a member");
            let mut result = direct(first)?;

            for member in members {
                include(&mut result, &direct(member)?);
            }

            // A callee without a result belongs to this component.
            for callee in component.iter().flat_map(|member| callees(member)) {
                if let Some(callee) = results.get(callee) {
                    include(&mut result, callee);
                }
            }

            let result = Arc::new(result);

            results.extend(component.into_iter().map(|member| (member, Arc::clone(&result))));
        }

        Ok(results)
    }

    /// Returns whether a function can never observe the cancellation of the current run.
    pub(in crate::compilation::product) fn cancellation_free(&self, key: &CodegenInstanceKey) -> bool {
        self.cancellation_free.contains(key)
    }

    pub(in crate::compilation::product) const fn graph(&self) -> &CodegenReachability {
        &self.graph
    }

    pub(in crate::compilation::product) fn instance(
        &self,
        key: &CodegenInstanceKey,
    ) -> Option<&ConcreteCodegenInstance> {
        self.instances.get(key)
    }

    pub(in crate::compilation::product) fn selected_native(
        &self,
        key: &CodegenInstanceKey,
    ) -> Option<&crate::compilation::product::codegen::reuse::SelectedNativeUnit> {
        self.selected_native.get(key)
    }

    #[cfg(test)]
    pub(in crate::compilation::product) fn selected_native_units(
        &self,
    ) -> impl Iterator<Item = &crate::compilation::product::codegen::reuse::SelectedNativeUnit> {
        self.selected_native.values()
    }

    pub(in crate::compilation::product) fn demands(&self) -> &[crate::compilation::product::codegen::NativeDemand] {
        &self.demands
    }

    pub(in crate::compilation::product) fn with_demands(
        mut self,
        added: impl IntoIterator<Item = crate::compilation::product::codegen::NativeDemand>,
    ) -> Self {
        // Existing Arc-backed demands remain shared while the planning phase extends them.
        let mut demands = self.demands.iter().cloned().chain(added).collect::<Vec<_>>();

        demands.sort_unstable();
        demands.dedup();

        self.demands = demands.into();

        self
    }

    pub(in crate::compilation::product) fn into_parts(self) -> ConcreteReachabilityParts {
        (self.graph, self.instances, self.demands, self.selected_native)
    }
}
