use std::collections::BTreeSet;

use bray_binder::BindingQueryContext;
use bray_checker::CheckerRequestContext;
use bray_codegen::{CodegenSpecialization, CodegenTarget, demanded_callable_instances_for_mir};
use bray_ir::MirUnitKey;
use bray_symbols::{
    AnySymbolId, CallableDefinitionId, CallableInstanceData, ExactSymbolId, ImplementationSymbolId, ProductKind,
    StaticSymbolId, SymbolKind, SymbolOrigin, TraitCallableMemberSymbolId,
};

use super::super::super::Compilation;
use super::super::super::binder::{CompilationBindingContext, has_visible_generic_parameters};
use super::super::super::implementation::implementation_fulfillments;
use super::super::super::substitution::empty_substitution;
use super::super::error::{ProductDataKind, ProductQueryContext, ProductQueryFailure};
use super::super::specialization::ConcreteCodegenInstance;
use super::error::NativeProductPlanningError;
use super::{ConcreteCodegenDemand, ConcreteCodegenRoot, NativeDemandReason};
use crate::fact::{CancellationToken, FactQueryError};

impl Compilation {
    pub(in crate::compilation::product) fn product_root_instances(
        &self,
        semantic: &bray_symbols::ProductSemantics,
        test_discovery: Option<&super::super::super::testing::TestDiscovery>,
        target: &CodegenTarget,
        cancellation: &CancellationToken,
    ) -> Result<Vec<ConcreteCodegenRoot>, NativeProductPlanningError> {
        let binding_context = self.binding_context(cancellation)?;

        crate::compilation::foreign::validate_source_roles(self)?;

        let mut symbols: Vec<(AnySymbolId, NativeDemandReason)> = match semantic.kind() {
            ProductKind::Executable | ProductKind::Test => {
                let reason = match semantic.kind() {
                    ProductKind::Executable => NativeDemandReason::ExecutableEntry,
                    ProductKind::Test => NativeDemandReason::TestEntry,
                    ProductKind::Library => unreachable!("entry products cannot be libraries"),
                };

                product_entry_symbols(semantic, test_discovery)?
                    .into_iter()
                    .map(|symbol| (symbol, reason))
                    .collect()
            }
            ProductKind::Library => semantic
                .public_symbols()
                .iter()
                .copied()
                .map(|symbol| (symbol, NativeDemandReason::LibraryExport))
                .collect(),
        };

        if semantic.kind() == ProductKind::Library {
            for implementation in semantic
                .public_symbols()
                .iter()
                .copied()
                .filter_map(ImplementationSymbolId::try_from_any)
            {
                symbols.extend(
                    implementation_fulfillments(&binding_context, implementation)?
                        .callables
                        .iter()
                        .copied()
                        .map(AnySymbolId::from)
                        .map(|symbol| (symbol, NativeDemandReason::ImplementationFulfillment)),
                );
            }

            let reachable = symbols.iter().map(|(symbol, _)| *symbol).collect();

            symbols.extend(
                self.functions_that_generic_code_calls(reachable, &binding_context, cancellation)?
                    .into_iter()
                    .map(|function| (function, NativeDemandReason::LibraryExport)),
            );

            symbols.extend(
                self.source_standard_library_helpers()?
                    .into_iter()
                    .map(|function| (function.into(), NativeDemandReason::GeneratedHelper)),
            );
        }

        for function in binding_context.symbols().functions() {
            if crate::compilation::foreign::has_source_role(self, function.id())? {
                symbols.push((function.id().into(), NativeDemandReason::RuntimeRole));

                continue;
            }

            if self
                .foreign_callable_contract_with_cancellation(function.id(), cancellation)?
                .value()
                .as_ref()
                .is_some_and(|contract| contract.direction() == bray_symbols::ForeignCallableDirection::Export)
            {
                symbols.push((function.id().into(), NativeDemandReason::NativeExport));
            }
        }

        for static_symbol in binding_context.symbols().statics() {
            if has_visible_generic_parameters(binding_context.symbols(), static_symbol.id().into()) {
                continue;
            }

            let template = self.static_instance_template(static_symbol.id())?;

            let ty = self.resolve_codegen_type(
                template.value().declared_type(),
                empty_substitution(binding_context.semantic_values(), static_symbol.id().into())?,
                cancellation,
            )?;

            let native_direction = self.foreign_static_direction(static_symbol.id(), cancellation)?;

            if native_direction == Some(bray_symbols::ForeignCallableDirection::Import) {
                continue;
            }

            let native_export = native_direction == Some(bray_symbols::ForeignCallableDirection::Export);

            // Initializer behavior includes conservative cleanup of aggregate temporaries.
            // The concrete stored type determines whether unused storage has cleanup work.
            if native_export || !self.codegen_cleanup_is_trivial(ty, cancellation)? {
                let reason = if native_export {
                    NativeDemandReason::NativeExport
                } else {
                    NativeDemandReason::StaticLifecycle
                };

                symbols.push((static_symbol.id().into(), reason));
            }
        }

        if semantic.kind() == ProductKind::Test {
            let mut seen = BTreeSet::new();

            symbols.retain(|symbol| seen.insert(*symbol));
        } else {
            symbols.sort_unstable();
            symbols.dedup();
        }

        let mut roots = Vec::new();

        for (symbol, reason) in symbols {
            if TraitCallableMemberSymbolId::try_from_any(symbol).is_some() {
                continue;
            }

            if has_visible_generic_parameters(binding_context.symbols(), symbol) {
                continue;
            }

            if let Some(declaration) = StaticSymbolId::try_from_any(symbol) {
                if let Some(root) = self.product_root_static(declaration, &binding_context, target, cancellation)? {
                    roots.push(ConcreteCodegenRoot::new(root, reason));
                }

                continue;
            }

            let Some(definition) = CallableDefinitionId::try_new(symbol) else {
                continue;
            };

            // Compiler-implemented declarations publish semantic operations, not native function bodies.
            if semantic.kind() == ProductKind::Library
                && self.callable_body_key(definition)?.is_none()
                && self
                    .checker_context(cancellation)?
                    .implementation_hook(symbol)
                    .map_err(FactQueryError::from)?
                    .is_some_and(|hook| hook.is_available())
            {
                continue;
            }

            let (callable, witnesses) =
                self.product_root_callable(symbol, definition, &binding_context, cancellation)?;

            let callable = self.concrete_codegen_callable(callable, witnesses, cancellation)?;

            if semantic.kind() == ProductKind::Library {
                roots.extend(
                    self.concrete_codegen_callable_defaults(definition, &callable)?
                        .into_iter()
                        .map(|root| ConcreteCodegenRoot::new(root, NativeDemandReason::CallableDefault)),
                );
            }

            roots.push(ConcreteCodegenRoot::new(callable, reason));
        }

        if semantic.kind() == ProductKind::Library {
            roots.extend(
                self.kept_instances(target, cancellation)?
                    .into_iter()
                    .map(|instance| ConcreteCodegenRoot::new(instance, NativeDemandReason::LibraryExport)),
            );
        }

        if semantic.kind() != ProductKind::Test {
            roots.sort_unstable();
            roots.dedup();
        }

        if roots.is_empty() && semantic.kind() == ProductKind::Executable {
            panic!("checked product must retain its selected executable root");
        }

        Ok(roots)
    }

    /// Returns the functions of this library that the generic code calls which other products can reach.
    ///
    /// Other products generate the instances of that code. They link these functions, which can be internal. `reachable`
    /// holds the declarations that other products can name.
    fn functions_that_generic_code_calls(
        &self,
        mut reachable: Vec<AnySymbolId>,
        binding_context: &CompilationBindingContext<'_>,
        cancellation: &CancellationToken,
    ) -> Result<BTreeSet<AnySymbolId>, NativeProductPlanningError> {
        let symbols = binding_context.symbols();

        let is_generic = |symbol: AnySymbolId| {
            symbol.kind() == SymbolKind::TraitCallableMember || has_visible_generic_parameters(symbols, symbol)
        };

        reachable.retain(|symbol| is_generic(*symbol));

        let mut seen = reachable.iter().copied().collect::<BTreeSet<_>>();
        let mut functions = BTreeSet::new();

        while let Some(symbol) = reachable.pop() {
            let Some(definition) = CallableDefinitionId::try_new(symbol) else {
                continue;
            };

            let Some(body) = self.callable_body_key(definition)? else {
                continue;
            };

            let lowered = self.lowered_unit_with_cancellation(body, cancellation)?;

            let Some(mir) = lowered.value().as_ref().and_then(bray_lowering::LoweredUnit::mir) else {
                continue;
            };

            for demand in demanded_callable_instances_for_mir(mir) {
                let callee = demand.reference().instance().definition().symbol();

                if symbols.symbol_origin(callee) != Some(SymbolOrigin::Source) {
                    continue;
                }

                if !is_generic(callee) {
                    functions.insert(callee);
                } else if seen.insert(callee) {
                    reachable.push(callee);
                }
            }
        }

        Ok(functions)
    }

    /// Returns the generic instances whose code this library keeps for other products.
    ///
    /// A product compiles most instances itself, because their code then fits their callers. The code of a kept instance
    /// spends its time in the system, so compiling it again only costs time.
    fn kept_instances(
        &self,
        target: &CodegenTarget,
        cancellation: &CancellationToken,
    ) -> Result<BTreeSet<ConcreteCodegenInstance>, NativeProductPlanningError> {
        let Some(caller) = self.source_function_that_calls_kept_instances()? else {
            return Ok(BTreeSet::new());
        };

        let symbol = AnySymbolId::from(caller);
        let definition = CallableDefinitionId::try_new(symbol).expect("a function is callable");
        let substitution = empty_substitution(self.semantic_value_store()?, symbol)?;
        let caller = CallableInstanceData::new(definition, substitution);
        let caller = self.concrete_codegen_callable(caller, [], cancellation)?;
        let mir = self.codegen_body_mir(caller.key(), cancellation)?;

        Ok(self
            .concrete_codegen_dependencies_for_mir(&caller, &mir, target, cancellation)?
            .iter()
            .map(ConcreteCodegenDemand::instance)
            .filter(|instance| instance.key().specialization() != &CodegenSpecialization::NonGeneric)
            // The roots outlive the calls that name them.
            .cloned()
            .collect())
    }

    fn product_root_static(
        &self,
        declaration: StaticSymbolId,
        binding_context: &CompilationBindingContext<'_>,
        target: &CodegenTarget,
        cancellation: &CancellationToken,
    ) -> Result<Option<ConcreteCodegenInstance>, NativeProductPlanningError> {
        if self.foreign_static_direction(declaration, cancellation)?
            == Some(bray_symbols::ForeignCallableDirection::Import)
        {
            return Ok(None);
        }

        let initializer = self.static_initializer_key(declaration)?.ok_or_else(|| {
            FactQueryError::from(ProductQueryFailure::missing(
                ProductQueryContext::Symbol(declaration.into()),
                ProductDataKind::StaticInitializer,
            ))
        })?;

        let substitution = empty_substitution(binding_context.semantic_values(), AnySymbolId::Static(declaration))?;

        let (witnesses, diagnostics) = self.static_instance_witnesses(
            declaration,
            substitution,
            cancellation,
            binding_context,
            Some(initializer.source().span()),
        )?;

        if diagnostics.has_errors() {
            return Err(super::super::super::CodegenPreparationError::Diagnostics(diagnostics).into());
        }

        let instance = bray_symbols::StaticInstanceKey::new(
            declaration,
            substitution,
            witnesses.iter().copied(),
            target.profile().identity().clone(),
        );

        let witnesses = self.concrete_codegen_witnesses(witnesses, cancellation)?;
        let specialization = self.codegen_specialization(substitution)?;

        Ok(Some(ConcreteCodegenInstance::static_initializer(
            MirUnitKey::Bound(initializer),
            instance,
            specialization,
            &witnesses,
            self.mir_target(),
        )))
    }

    fn foreign_static_direction(
        &self,
        declaration: StaticSymbolId,
        cancellation: &CancellationToken,
    ) -> Result<Option<bray_symbols::ForeignCallableDirection>, FactQueryError> {
        Ok(self
            .foreign_static_contract_with_cancellation(declaration, cancellation)?
            .value()
            .as_ref()
            .map(bray_symbols::ForeignStaticContract::direction))
    }

    fn product_root_callable(
        &self,
        symbol: AnySymbolId,
        definition: CallableDefinitionId,
        binding_context: &CompilationBindingContext<'_>,
        cancellation: &CancellationToken,
    ) -> Result<(CallableInstanceData, Vec<bray_symbols::ImplementationInstanceId>), NativeProductPlanningError> {
        let Some(implementation) = binding_context
            .symbols()
            .containing_symbol(symbol)
            .and_then(ImplementationSymbolId::try_from_any)
        else {
            let substitution = empty_substitution(self.semantic_value_store()?, symbol)?;

            return Ok((CallableInstanceData::new(definition, substitution), Vec::new()));
        };

        if matches!(implementation, ImplementationSymbolId::Inherent(_)) {
            let values = self.semantic_value_store()?;

            let implementation_substitution = empty_substitution(values, implementation.into_any())?;

            let callable =
                super::super::super::implementation::callable_instance(values, symbol, [implementation_substitution])?;

            return Ok((callable, Vec::new()));
        }

        let headers = self.implementation_headers_with(implementation, cancellation)?;

        let header = headers
            .as_ref()
            .and_then(|headers| headers.value().header(implementation))
            .ok_or_else(|| {
                FactQueryError::from(ProductQueryFailure::missing(
                    ProductQueryContext::Symbol(implementation.into_any()),
                    ProductDataKind::ImplementationHeader,
                ))
            })?;

        let values = self.semantic_value_store()?;

        let application = values.trait_application_data(header.trait_application());

        let implementation_substitution = empty_substitution(values, implementation.into_any())?;

        let callable = super::super::super::implementation::callable_instance(
            values,
            symbol,
            [application.substitution(), implementation_substitution],
        )
        .map_err(NativeProductPlanningError::from)?;

        let witness = values
            .intern_implementation_instance(bray_symbols::ImplementationInstanceData::new(
                implementation,
                implementation_substitution,
            ))
            .map_err(FactQueryError::SemanticValueStore)?;

        Ok((callable, vec![witness]))
    }
}

pub(super) fn product_entry_symbols(
    semantic: &bray_symbols::ProductSemantics,
    test_discovery: Option<&super::super::super::testing::TestDiscovery>,
) -> Result<Vec<AnySymbolId>, NativeProductPlanningError> {
    match semantic.kind() {
        ProductKind::Executable => Ok(semantic.entrypoint().map(AnySymbolId::from).into_iter().collect()),
        ProductKind::Test => {
            let discovery = test_discovery.ok_or_else(|| {
                FactQueryError::from(ProductQueryFailure::missing(
                    ProductQueryContext::Product(ProductKind::Test),
                    ProductDataKind::TestDiscovery,
                ))
            })?;

            Ok(discovery
                .catalog()
                .entries()
                .iter()
                .filter_map(|entry| discovery.function(entry.identity()))
                .map(AnySymbolId::from)
                .collect())
        }
        ProductKind::Library => Ok(Vec::new()),
    }
}
