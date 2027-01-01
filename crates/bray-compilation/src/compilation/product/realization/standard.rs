use bray_checker::CheckerRequestContext;
use bray_compiler_known::{COMPILER_KNOWN_CATALOG, ImplementationHook, RecognizedStandardLibraryDeclarationKey};
use bray_ir::MirStandardLibraryHelper;
use bray_symbols::{
    CallableDefinitionId, CallableInstanceData, ConstraintReference, ExactSymbolId, FunctionSymbolId, GenericArgument,
    GenericOwnerId, GenericSubstitutionData, ImplementationInstanceId, PackageIdentity, SatisfiedConstraint,
};

use super::super::super::{CodegenPreparationError, Compilation};
use super::super::specialization::ConcreteCodegenInstance;
use crate::compilation::binder::{binding_query_error, generic_parameter_ids};
use crate::compilation::substitution::empty_substitution;
use crate::fact::{CancellationToken, FactQueryError};

impl Compilation {
    pub(super) fn concrete_standard_library_helper(
        &self,
        helper: MirStandardLibraryHelper,
        cancellation: &CancellationToken,
    ) -> Result<ConcreteCodegenInstance, CodegenPreparationError> {
        let callable = self.standard_library_helper_callable(helper, cancellation)?;

        self.concrete_codegen_callable(callable, cancellation)
    }

    pub(in crate::compilation) fn standard_library_helper_callable(
        &self,
        helper: MirStandardLibraryHelper,
        cancellation: &CancellationToken,
    ) -> Result<CallableInstanceData, CodegenPreparationError> {
        let definition = self.standard_library_function(standard_library_helper_key(helper), cancellation)?;
        let substitution = empty_substitution(self.semantic_value_store()?, definition.symbol())?;

        Ok(CallableInstanceData::new(definition, substitution))
    }

    /// Returns the function that runs when a body calls `callable`. A body that waits for a task in place needs no call.
    /// Every other call of a task operation runs the function of the standard library that waits for the task. An
    /// iterator that says nothing about passing elements runs the function that passes them one by one. `implementation`
    /// is the one that takes the body from its trait.
    pub(in crate::compilation::product) fn called_function(
        &self,
        callable: CallableInstanceData,
        implementation: Option<ImplementationInstanceId>,
        cancellation: &CancellationToken,
    ) -> Result<(CallableInstanceData, Option<ImplementationInstanceId>), CodegenPreparationError> {
        let hook = self
            .checker_context(cancellation)?
            .implementation_hook(callable.definition().symbol())
            .map_err(FactQueryError::from)?;

        let key = match hook.map(|hook| hook.hook()) {
            Some(ImplementationHook::TaskJoin) => "StandardTaskJoin",
            Some(ImplementationHook::TaskCancel) => "StandardTaskCancel",
            Some(ImplementationHook::IteratorAdvance) => "StandardAdvanceEach",
            _ => return Ok((callable, implementation)),
        };

        let values = self.semantic_value_store()?;
        let definition = self.standard_library_function(key, cancellation)?;
        let binding_context = self.binding_context(cancellation)?;

        let parameters = match binding_context.imported_symbols().map_err(binding_query_error)? {
            Some(imported) if imported.imported_semantic_address(definition.symbol()).is_some() => {
                generic_parameter_ids(imported, definition.symbol())
            }
            _ => generic_parameter_ids(self.symbol_graph()?, definition.symbol()),
        }
        .map_err(binding_query_error)?;

        let owner = GenericOwnerId::try_new(definition.symbol()).expect("a function can have generic parameters");

        let (arguments, choices) = match implementation {
            Some(implementation) => {
                let trait_self = self.trait_self(None, implementation, cancellation)?;
                let trait_self = values.generic_substitution_data(trait_self);

                let (_, iterator) = trait_self
                    .contextual_self()
                    .expect("the implementation of a trait has a `Self`");

                // The first constraint of the function says that its cursor is an iterator.
                let choice = trait_self
                    .choice(&ConstraintReference::of_trait_self(trait_self.owner()))
                    .map(|choice| SatisfiedConstraint::new(ConstraintReference::new(owner, 0), choice.clone()));

                (vec![GenericArgument::Type(iterator)], choice)
            }
            None => {
                let completion = values.generic_substitution_data(callable.substitution());

                (completion.bindings().iter().map(|binding| binding.argument()).collect(), None)
            }
        };

        let substitution = GenericSubstitutionData::try_new(owner, parameters, arguments)
            .expect("the function takes the completion type of the task or the type of the iterator")
            .with_choices(choices);

        let substitution = values
            .intern_generic_substitution(substitution)
            .map_err(FactQueryError::SemanticValueStore)?;

        Ok((CallableInstanceData::new(definition, substitution), None))
    }

    /// Returns the functions of this library that the generated code of any product can call.
    pub(in crate::compilation::product) fn source_standard_library_helpers(
        &self,
    ) -> Result<Vec<FunctionSymbolId>, CodegenPreparationError> {
        if !self.is_standard_library_source() {
            return Ok(Vec::new());
        }

        MirStandardLibraryHelper::ALL
            .into_iter()
            .filter_map(|helper| {
                self.source_standard_library_function(standard_library_helper_key(helper))
                    .transpose()
            })
            .collect()
    }

    /// Returns the function of this library that calls the generic instances which the library keeps for other products.
    pub(in crate::compilation::product) fn source_function_that_calls_kept_instances(
        &self,
    ) -> Result<Option<FunctionSymbolId>, CodegenPreparationError> {
        if !self.is_standard_library_source() {
            return Ok(None);
        }

        self.source_standard_library_function("StandardPrintCommonTypes")
    }

    fn standard_library_function(
        &self,
        key: &'static str,
        cancellation: &CancellationToken,
    ) -> Result<CallableDefinitionId, CodegenPreparationError> {
        let declaration = COMPILER_KNOWN_CATALOG
            .recognized_standard_library_declaration_by_key(&recognized_function_key(key))
            .unwrap_or_else(|| panic!("the catalog has the function {key}"));

        let function = if self.declares_recognized(declaration) {
            self.source_standard_library_function(key)?
        } else {
            self.imported_standard_library_function(key, cancellation)?
        };

        Ok(function
            .and_then(|function| CallableDefinitionId::try_new(function.into()))
            .unwrap_or_else(|| panic!("the standard library doesn't declare {key}")))
    }

    fn source_standard_library_function(
        &self,
        key: &'static str,
    ) -> Result<Option<FunctionSymbolId>, CodegenPreparationError> {
        let function = self.source_standard_library_declaration(&recognized_function_key(key))?;

        Ok(function.and_then(FunctionSymbolId::try_from_any))
    }

    fn imported_standard_library_function(
        &self,
        key: &'static str,
        cancellation: &CancellationToken,
    ) -> Result<Option<FunctionSymbolId>, CodegenPreparationError> {
        let package = COMPILER_KNOWN_CATALOG
            .recognized_standard_library_declaration_by_key(&recognized_function_key(key))
            .map(|declaration| COMPILER_KNOWN_CATALOG.recognized_standard_library_package(declaration))
            .and_then(PackageIdentity::try_new)
            .unwrap_or_else(|| panic!("the catalog has the function {key}"));

        let imported = self.imported_symbol_skeleton_result_with_cancellation(cancellation)?;

        if imported.diagnostics().has_errors() {
            // Preserve the dependency's exact failure beyond the borrowed query result.
            return Err(CodegenPreparationError::Diagnostics(imported.diagnostics().clone()));
        }

        if !imported
            .value()
            .as_ref()
            .is_some_and(|imported| imported.package_by_identity(&package).is_some())
        {
            if self.dependency_interfaces().iter().any(|input| input.package() == &package) {
                return Ok(None);
            }

            return Err(CodegenPreparationError::MissingStandardLibrary);
        };

        let function = self.standard_library_declaration(&recognized_function_key(key), cancellation)?;

        Ok(function.and_then(FunctionSymbolId::try_from_any))
    }
}

fn recognized_function_key(key: &'static str) -> RecognizedStandardLibraryDeclarationKey {
    RecognizedStandardLibraryDeclarationKey::try_new(key)
        .expect("every required standard library function has a valid catalog key")
}

fn standard_library_helper_key(helper: MirStandardLibraryHelper) -> &'static str {
    match helper {
        MirStandardLibraryHelper::MemoryAllocate => "StandardRuntimeMemoryAllocate",
        MirStandardLibraryHelper::MemoryReallocate => "StandardRuntimeMemoryReallocate",
        MirStandardLibraryHelper::MemoryDeallocate => "StandardRuntimeMemoryDeallocate",
        MirStandardLibraryHelper::MemoryGrownCapacity => "StandardRuntimeMemoryGrownCapacity",
        MirStandardLibraryHelper::StringScalarCount => "StandardRuntimeStringScalarCount",
        MirStandardLibraryHelper::StringEquals => "StandardRuntimeStringEquals",
        MirStandardLibraryHelper::StringCompare => "StandardRuntimeStringCompare",
        MirStandardLibraryHelper::StringScalarAt => "StandardRuntimeStringScalarAt",
        MirStandardLibraryHelper::StringFromUtf8 => "StandardRuntimeStringFromUtf8",
        MirStandardLibraryHelper::CharacterScalarValue => "StandardRuntimeCharacterScalarValue",
        MirStandardLibraryHelper::CharacterFromScalarValue => "StandardRuntimeCharacterFromScalarValue",
        MirStandardLibraryHelper::CharacterIsAlphabetic => "StandardRuntimeCharacterIsAlphabetic",
        MirStandardLibraryHelper::CharacterIsNumeric => "StandardRuntimeCharacterIsNumeric",
        MirStandardLibraryHelper::CharacterIsWhitespace => "StandardRuntimeCharacterIsWhitespace",
    }
}

#[cfg(test)]
mod tests {
    use bray_binder::BindingQueryContext;
    use bray_compiler_known::{COMPILER_KNOWN_CATALOG, RecognizedStandardLibraryDeclarationKey};
    use bray_diagnostics::DiagnosticBag;
    use bray_ir::MirStandardLibraryHelper;
    use bray_symbols::{ExecutionProperty, PackageIdentity, TypeData};

    use crate::compilation::generic_constraint::KnownConditions;
    use crate::fact::CancellationToken;
    use crate::test_support::{RUNTIME_MEMORY_SOURCE, source_input};
    use crate::{Compilation, CompilationRequest};

    #[test]
    fn demanded_helpers_report_an_absent_standard_library_dependency() {
        let compilation = crate::test_support::compilation("module app; func value() -> u8 { return 1; }");

        for helper in MirStandardLibraryHelper::ALL {
            assert!(matches!(
                compilation.standard_library_helper_callable(helper, &CancellationToken::new()),
                Err(crate::CodegenPreparationError::MissingStandardLibrary)
            ));
        }
    }

    #[test]
    fn every_mir_standard_library_helper_has_a_catalog_declaration() {
        for helper in MirStandardLibraryHelper::ALL {
            let key = RecognizedStandardLibraryDeclarationKey::try_new(super::standard_library_helper_key(helper))
                .unwrap_or_else(|| panic!("standard-library helper key must be valid"));

            assert!(
                COMPILER_KNOWN_CATALOG
                    .recognized_standard_library_declaration_by_key(&key)
                    .is_some(),
                "{helper:?} has no catalog declaration",
            );
        }
    }

    /// The compiler reads no outcome after these calls and reserves no room for a panic report.
    #[test]
    fn the_functions_that_free_and_reallocate_memory_promise_total() {
        let compilation = crate::test_support::production_standard_library_compilation(
            crate::SelectedTarget::baseline(),
            "module app;",
        );

        let cancellation = CancellationToken::new();

        let context = compilation
            .binding_context(&cancellation)
            .unwrap_or_else(|error| panic!("the standard library must bind: {error:?}"));

        for helper in [
            MirStandardLibraryHelper::MemoryDeallocate,
            MirStandardLibraryHelper::MemoryReallocate,
        ] {
            let callable = compilation
                .standard_library_helper_callable(helper, &cancellation)
                .unwrap_or_else(|error| panic!("the standard library must declare {helper:?}: {error:?}"));

            let signature = compilation
                .resolve_callable_instance_signature(
                    &context,
                    callable,
                    &KnownConditions::default(),
                    &mut DiagnosticBag::new(),
                )
                .unwrap_or_else(|error| panic!("the signature must resolve: {error:?}"))
                .expect("a memory function has a signature");

            let TypeData::Callable(callable) = context.semantic_values().type_data(signature.callable_type()) else {
                panic!("a function has a callable type");
            };

            assert!(
                callable
                    .phase_behaviors()
                    .invocation()
                    .execution_properties()
                    .contains(&ExecutionProperty::Total),
                "{helper:?} promises total"
            );
        }
    }

    #[test]
    fn source_runtime_memory_helpers_are_recognized() {
        let package = PackageIdentity::try_new(bray_standard_library::PUBLIC_STANDARD_LIBRARY_PACKAGE_IDENTITY)
            .unwrap_or_else(|| panic!("standard-library package identity must be valid"));

        let source = source_input(RUNTIME_MEMORY_SOURCE, 0);

        let request = CompilationRequest::new(package, vec![source]).with_standard_library_source_authority();

        let compilation = Compilation::load(request);

        assert!(
            !compilation.check_diagnostics().has_errors(),
            "{:#?}",
            compilation.check_diagnostics()
        );

        for helper in [
            MirStandardLibraryHelper::MemoryAllocate,
            MirStandardLibraryHelper::MemoryReallocate,
            MirStandardLibraryHelper::MemoryDeallocate,
        ] {
            compilation
                .concrete_standard_library_helper(helper, &CancellationToken::new())
                .unwrap_or_else(|error| panic!("runtime memory helper must realize: {error:?}"));
        }
    }
}
