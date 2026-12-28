use std::sync::Arc;

use bray_binder::SymbolQueryProvider;
use bray_diagnostics::{DiagnosticBag, DiagnosticResult};
use bray_symbols::{
    GenericSubstitutionId, ImplementationCandidate, ImplementationCandidateSet, ImplementationCoherenceEvidence,
    ImplementationCoherenceParticipant, ImplementationCoherenceQuery, ImplementationHeadTemplateQuery,
    ImplementationRequirementKey, ImplementationSymbolId, SymbolQueryRequest, TraitSymbolId,
};

use super::index::{ImplementationHeader, ImplementationHeaderIndex};
use super::traits::TraitImplementation;
use crate::compilation::binder::CompilationBindingContext;
use crate::fact::{CancellationToken, CompilationFactKey, FactQueryError};

impl super::super::Compilation {
    /// Returns uncommitted implementation candidates for one exact requirement.
    pub fn implementation_candidate_set_result(
        &self,
        key: ImplementationRequirementKey,
    ) -> Result<Arc<DiagnosticResult<ImplementationCandidateSet>>, FactQueryError> {
        self.implementation_candidate_set_result_with_cancellation(key, &self.state.cancellation)
    }

    pub(in crate::compilation) fn implementation_candidate_set_result_with_cancellation(
        &self,
        key: ImplementationRequirementKey,
        cancellation: &CancellationToken,
    ) -> Result<Arc<DiagnosticResult<ImplementationCandidateSet>>, FactQueryError> {
        let cell = self.state.implementation_candidate_sets.cell(key);

        let result = cell.get_or_compute(
            &self.state.fact_runtime,
            CompilationFactKey::ImplementationCandidateSet(key),
            cancellation,
            || self.compute_implementation_candidate_set(key, cancellation).map(Arc::new),
        )?;

        // Exact results are Arc-backed so callers do not retain the cache-cell map lock.
        Ok(Arc::clone(result))
    }

    /// Returns the headers of the participating implementations of a trait.
    pub(in crate::compilation) fn implementation_header_index(
        &self,
        definition: TraitSymbolId,
        cancellation: &CancellationToken,
    ) -> Result<Arc<DiagnosticResult<ImplementationHeaderIndex>>, FactQueryError> {
        let cell = self.state.implementation_indexes.cell(definition);

        let result = cell.get_or_compute(
            &self.state.fact_runtime,
            CompilationFactKey::ImplementationHeaderIndex(definition),
            cancellation,
            || self.compute_implementation_header_index(definition, cancellation).map(Arc::new),
        )?;

        // Exact results are Arc-backed so callers do not retain the cache-cell map lock.
        Ok(Arc::clone(result))
    }

    /// Returns the headers of the participating implementations of the trait that an implementation implements, or
    /// nothing for one that doesn't participate.
    pub(in crate::compilation) fn implementation_headers_with(
        &self,
        implementation: ImplementationSymbolId,
        cancellation: &CancellationToken,
    ) -> Result<Option<Arc<DiagnosticResult<ImplementationHeaderIndex>>>, FactQueryError> {
        self.implemented_traits(cancellation)?
            .value()
            .trait_of(implementation)
            .map(|definition| self.implementation_header_index(definition, cancellation))
            .transpose()
    }

    fn compute_implementation_header_index(
        &self,
        definition: TraitSymbolId,
        cancellation: &CancellationToken,
    ) -> Result<DiagnosticResult<ImplementationHeaderIndex>, FactQueryError> {
        let values = self.semantic_value_store()?;
        let context = self.binding_context(cancellation)?;
        let traits = self.implemented_traits(cancellation)?;
        let mut headers = Vec::new();

        for participant in traits.value().implementations(definition) {
            cancellation.check()?;

            let imported =
                self.imported_implementation_header(&context, &participant.key, participant.implementation)?;

            headers.push(match imported {
                Some(header) => header,
                None => self.declared_implementation_header(&context, participant)?,
            });
        }

        let diagnostics = DiagnosticBag::merged_all(
            headers
                .iter()
                .map(ImplementationHeader::diagnostics)
                .chain([traits.diagnostics()]),
        );

        Ok(DiagnosticResult::new(
            ImplementationHeaderIndex::new(headers, values),
            diagnostics,
        ))
    }

    /// Returns the header of a trait implementation of this package or a built-in one.
    fn declared_implementation_header(
        &self,
        context: &CompilationBindingContext<'_>,
        participant: &TraitImplementation,
    ) -> Result<ImplementationHeader, FactQueryError> {
        let implementation = participant.implementation;

        let contribution_gate = self
            .product_source_graph()?
            .symbol_contribution_gate(self.symbol_graph()?, implementation.into_any());

        let head = context
            .resolve_symbol_query(SymbolQueryRequest::<ImplementationHeadTemplateQuery>::new(implementation))
            .map_err(super::super::binder::binding_query_error)?;

        let coherence = context
            .resolve_symbol_query(SymbolQueryRequest::<ImplementationCoherenceQuery>::new(implementation))
            .map_err(super::super::binder::binding_query_error)?;

        let trait_application = coherence
            .value()
            .trait_application()
            .unwrap_or_else(|| panic!("a trait implementation has a trait: {implementation:?}"));

        // Headers retain their stable key, the immutable generic template and Arc-backed target dependencies.
        Ok(ImplementationHeader::new(
            participant.key.clone(),
            implementation,
            coherence.value().subject(),
            trait_application,
            head.value().generic().clone(),
            contribution_gate.into_iter().flat_map(|gate| {
                gate.dependencies()
                    .iter()
                    .copied()
                    .map(bray_symbols::TargetDependency::Property)
            }),
            DiagnosticBag::merged_all([head.diagnostics(), coherence.diagnostics()]),
        )
        .with_tuple_elements(self.is_tuple_implementation(implementation.into_any())))
    }

    fn compute_implementation_candidate_set(
        &self,
        key: ImplementationRequirementKey,
        cancellation: &CancellationToken,
    ) -> Result<DiagnosticResult<ImplementationCandidateSet>, FactQueryError> {
        let values = self.semantic_value_store()?;
        let definition = values.trait_application_data(key.trait_application()).definition();
        let index = self.implementation_header_index(definition, cancellation)?;

        let compatible = index.value().compatible_headers(key.subject(), values);

        let diagnostics = DiagnosticBag::merged_all(compatible.iter().map(|header| header.diagnostics()));

        let mut matched = Vec::new();

        for header in compatible {
            cancellation.check()?;

            if self.target_dependency_mismatch(header.target_dependencies())?.is_some() {
                continue;
            }

            let Some(substitution) =
                self.match_implementation_header(header, key.subject(), key.trait_application(), cancellation)?
            else {
                continue;
            };

            matched.push((header, substitution));
        }

        Ok(DiagnosticResult::new(candidate_set(key, &matched), diagnostics))
    }
}

/// Returns the candidates that matching headers give for a requirement, each with the substitution that it matches under.
pub(super) fn candidate_set(
    key: ImplementationRequirementKey,
    matched: &[(&ImplementationHeader, GenericSubstitutionId)],
) -> ImplementationCandidateSet {
    if matched.is_empty() {
        return ImplementationCandidateSet::try_new(key, []).unwrap_or_else(|cause| {
            panic!(
                "semantic ImplementationCandidateSet construction failed: requirement={:?}, cause={:?}",
                key, cause
            )
        });
    }

    let coherence = ImplementationCoherenceEvidence::try_new(
        key,
        matched.iter().map(|(header, _)| {
            // Coherence evidence owns stable keys beyond the borrowed index traversal.
            ImplementationCoherenceParticipant::new(header.key().clone(), header.implementation())
        }),
    )
    .unwrap_or_else(|cause| {
        panic!(
            "semantic ImplementationCoherenceEvidence construction failed: requirement={:?}, cause={:?}",
            key, cause
        )
    });

    let candidates = matched.iter().map(|(header, substitution)| {
        let implementation = header.implementation();

        // Candidate records independently retain Arc-backed declaration evidence.
        ImplementationCandidate::try_new(
            header.key().clone(),
            implementation,
            *substitution,
            header.constraints().iter().cloned(),
            header.target_dependencies().iter().cloned(),
            coherence.clone(),
        )
        .unwrap_or_else(|cause| {
            panic!("semantic ImplementationCandidate construction failed: requirement={:?}, implementation={:?}, cause={:?}", key, implementation, cause)
        })
    });

    ImplementationCandidateSet::try_new(key, candidates.collect::<Vec<_>>()).unwrap_or_else(|cause| {
        panic!(
            "semantic ImplementationCandidateSet construction failed: requirement={:?}, cause={:?}",
            key, cause
        )
    })
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use bray_compiler_known::{CompilerKnownDeclarationKey, RepresentationRole};
    use bray_symbols::{
        GenericArgument, GenericOwnerId, GenericParameterSymbolId, GenericSubstitutionData,
        ImplementationCoherenceDomainKey, ImplementationRequirementKey, ImplementationSelection,
        ImplementationSymbolId, NamedTraitImplementationSymbolId, NamedTypeSymbolId, StructSymbolId, SymbolOrigin,
        TraitApplicationData, TypeData,
    };
    use bray_target::TargetPropertyKind;

    use crate::fact::CompilationFactKey;
    use crate::test_support::{compilation, encoded_semantic_dependency, package_identity, source_input};
    use crate::{CancellationToken, Compilation, CompilationRequest};

    const IMPLEMENTATIONS: &str = r#"module app;

trait Converts<T>
{
}

struct Wrapper<T>
{
}

impl WrapperConverts = Wrapper<T>(Converts<T>)
    with(true)
{
}
"#;

    #[test]
    fn exact_queries_specialize_generic_headers_and_preserve_constraints() {
        let compilation = compilation(IMPLEMENTATIONS);
        let fixture = CandidateFixture::new(&compilation);

        let first = compilation
            .implementation_candidate_set_result(fixture.requirement)
            .unwrap_or_else(|error| panic!("candidate query must complete: {error:?}"));

        let second = compilation
            .implementation_candidate_set_result(fixture.requirement)
            .unwrap_or_else(|error| panic!("candidate query must remain available: {error:?}"));

        assert!(Arc::ptr_eq(&first, &second));
        assert!(first.diagnostics().is_empty());

        let [candidate] = first.value().candidates() else {
            panic!("exact generic implementation must produce one candidate");
        };

        assert_eq!(candidate.implementation(), fixture.implementation);
        assert_eq!(candidate.constraints().len(), 1);
        assert!(candidate.target_dependencies().is_empty());
        assert_eq!(candidate.coherence().key(), fixture.requirement);

        let values = compilation
            .semantic_value_store()
            .unwrap_or_else(|error| panic!("semantic values must be available: {error:?}"));

        let substitution = values.generic_substitution_data(candidate.substitution());

        assert_eq!(
            substitution.argument_for(fixture.implementation_parameter),
            Some(GenericArgument::Type(fixture.boolean))
        );
    }

    #[test]
    fn implementation_selection_proves_constraints_before_committing_a_witness() {
        let accepted = compilation(IMPLEMENTATIONS);
        let fixture = CandidateFixture::new(&accepted);

        let first = accepted
            .implementation_selection_result(fixture.requirement)
            .unwrap_or_else(|error| panic!("implementation selection must complete: {error:?}"));

        let second = accepted
            .implementation_selection_result(fixture.requirement)
            .unwrap_or_else(|error| panic!("implementation selection must remain available: {error:?}"));

        assert!(Arc::ptr_eq(&first, &second));
        assert!(first.diagnostics().is_empty());

        let ImplementationSelection::Selected(instance) = first.value() else {
            panic!("satisfied implementation constraints must select one witness");
        };

        let values = accepted
            .semantic_value_store()
            .unwrap_or_else(|error| panic!("semantic values must be available: {error:?}"));

        let instance = values.implementation_instance_data(*instance);

        assert_eq!(instance.definition(), fixture.implementation);

        let rejected = compilation(&IMPLEMENTATIONS.replace("with(true)", "with(false)"));
        let rejected_fixture = CandidateFixture::new(&rejected);

        let selection = rejected
            .implementation_selection_result(rejected_fixture.requirement)
            .unwrap_or_else(|error| panic!("rejected selection must complete: {error:?}"));

        assert_eq!(*selection.value(), ImplementationSelection::Unavailable);
    }

    #[test]
    fn source_headers_retain_target_dependencies_for_applicability() {
        let source = target_gated_implementations("target.scalar.U64");
        let compilation = compilation(&source);
        let fixture = CandidateFixture::new(&compilation);

        let candidates = compilation
            .implementation_candidate_set_result(fixture.requirement)
            .unwrap_or_else(|error| panic!("candidate query must complete: {error:?}"));

        let [candidate] = candidates.value().candidates() else {
            panic!("enabled target-gated implementation must produce one candidate");
        };

        let [bray_symbols::TargetDependency::Property(dependency)] = candidate.target_dependencies() else {
            panic!("target-gated implementation must retain one target dependency");
        };

        assert_eq!(
            compilation
                .available_compiler_known_symbols()
                .provider()
                .symbol_target_property(dependency.property()),
            Some(TargetPropertyKind::ScalarU64)
        );
    }

    #[test]
    fn target_disabled_implementations_do_not_enter_active_source_identity() {
        let source = target_gated_implementations("target.atomic.U128");
        let compilation = compilation(&source);
        let requirement = candidate_requirement(&compilation);

        let candidates = compilation
            .implementation_candidate_set_result(requirement.key)
            .unwrap_or_else(|error| panic!("candidate query must complete: {error:?}"));

        assert!(candidates.diagnostics().is_empty());
        assert!(candidates.value().candidates().is_empty());

        let symbols = compilation
            .symbol_graph()
            .unwrap_or_else(|error| panic!("symbol graph must be available: {error:?}"));

        assert!(
            symbols
                .named_trait_implementations()
                .iter()
                .all(|symbol| symbol.origin() != SymbolOrigin::Source)
        );
    }

    #[test]
    fn exact_queries_are_independently_cached_and_concurrently_stable() {
        let compilation = compilation(IMPLEMENTATIONS);
        let fixture = CandidateFixture::new(&compilation);

        let unrelated = ImplementationRequirementKey::new(fixture.boolean, fixture.requirement.trait_application());

        let results = std::thread::scope(|scope| {
            let first = scope.spawn(|| compilation.implementation_candidate_set_result(fixture.requirement));

            let second = scope.spawn(|| compilation.implementation_candidate_set_result(fixture.requirement));

            [first, second].map(|thread| {
                thread
                    .join()
                    .unwrap_or_else(|_| panic!("candidate query thread must not panic"))
                    .unwrap_or_else(|error| panic!("candidate query must complete: {error:?}"))
            })
        });

        assert!(Arc::ptr_eq(&results[0], &results[1]));

        let unrelated = compilation
            .implementation_candidate_set_result(unrelated)
            .unwrap_or_else(|error| panic!("unrelated candidate query must complete: {error:?}"));

        assert!(unrelated.value().candidates().is_empty());
        assert_eq!(results[0].value().candidates().len(), 1);
    }

    #[test]
    fn cancelled_candidate_queries_do_not_publish_partial_results() {
        let compilation = compilation(IMPLEMENTATIONS);
        let fixture = CandidateFixture::new(&compilation);
        let cancellation = CancellationToken::new();

        cancellation.cancel();

        assert_eq!(
            compilation.implementation_candidate_set_result_with_cancellation(fixture.requirement, &cancellation,),
            Err(crate::FactQueryError::Cancelled)
        );

        assert_eq!(
            compilation
                .state
                .implementation_candidate_sets
                .is_published(&fixture.requirement),
            Ok(false)
        );
    }

    #[test]
    fn compiler_known_implementation_headers_participate_by_availability() {
        let compilation = compilation("module app;");

        let Some(key) = CompilerKnownDeclarationKey::try_new("HeapStorageImplementation") else {
            panic!("HeapStorageImplementation must be a valid declaration key");
        };

        let Some(implementation) = compilation
            .available_compiler_known_symbols()
            .declaration_symbol::<NamedTraitImplementationSymbolId>(&key)
        else {
            panic!("catalog must expose the HeapStorage implementation");
        };

        let implementation = ImplementationSymbolId::NamedTrait(implementation);

        let domain = ImplementationCoherenceDomainKey::new(compilation.package_identity().clone());

        let participation = compilation
            .implementation_participation(domain)
            .unwrap_or_else(|error| panic!("implementation participation must complete: {error:?}"));

        assert!(
            participation
                .value()
                .implementations()
                .iter()
                .any(|participant| participant.implementation() == implementation)
        );
    }

    #[test]
    fn candidate_indexes_depend_on_participation_without_demanding_dependency_interfaces() {
        let interface = bray_package_interface::test_support::encoded_semantic_test_interface();

        let request = CompilationRequest::new(package_identity(), vec![source_input(IMPLEMENTATIONS, 0)])
            .with_dependency_interfaces([encoded_semantic_dependency(&interface)]);

        let compilation = Compilation::load(request);

        let fixture = CandidateFixture::new(&compilation);
        let domain = ImplementationCoherenceDomainKey::new(package_identity());

        assert_eq!(compilation.state.implementation_participation.is_published(&domain), Ok(false));

        assert!(
            compilation
                .state
                .loaded_dependency_interfaces
                .iter()
                .all(|interface| interface.get().is_none())
        );

        let candidates = compilation
            .implementation_candidate_set_result(fixture.requirement)
            .unwrap_or_else(|error| panic!("candidate query must complete: {error:?}"));

        assert_eq!(candidates.value().candidates().len(), 1);

        assert_eq!(compilation.state.implementation_participation.is_published(&domain), Ok(true));

        assert!(
            compilation
                .state
                .loaded_dependency_interfaces
                .iter()
                .all(|interface| interface.get().is_none())
        );

        let dependencies = compilation
            .state
            .fact_runtime
            .dependencies(&CompilationFactKey::ImplementedTraits)
            .unwrap_or_else(|error| panic!("the dependencies must be readable: {error:?}"))
            .unwrap_or_else(|| panic!("the implemented traits must be published"));

        assert!(dependencies.contains(&CompilationFactKey::ImplementationParticipation(domain)));
    }

    #[test]
    fn a_requirement_reads_only_the_headers_of_its_trait() {
        let compilation = compilation(IMPLEMENTATIONS);
        let fixture = CandidateFixture::new(&compilation);

        compilation
            .implementation_candidate_set_result(fixture.requirement)
            .expect("the candidates must be found");

        let required = compilation
            .semantic_value_store()
            .expect("semantic values must be available")
            .trait_application_data(fixture.requirement.trait_application())
            .definition();

        let read = compilation
            .implemented_traits(&CancellationToken::new())
            .expect("the implemented traits must be found")
            .value()
            .traits()
            .filter(|definition| {
                compilation
                    .state
                    .implementation_indexes
                    .is_published(definition)
                    .expect("the state of the index must be readable")
            })
            .collect::<Vec<_>>();

        assert_eq!(read, [required]);
    }

    struct CandidateFixture {
        requirement: ImplementationRequirementKey,
        implementation: ImplementationSymbolId,
        implementation_parameter: GenericParameterSymbolId,
        boolean: bray_symbols::TypeId,
    }

    impl CandidateFixture {
        fn new(compilation: &Compilation) -> Self {
            let requirement = candidate_requirement(compilation);

            let symbols = compilation
                .symbol_graph()
                .unwrap_or_else(|error| panic!("symbol graph must be available: {error:?}"));

            let implementations = symbols
                .named_trait_implementations()
                .iter()
                .filter(|symbol| symbol.origin() == SymbolOrigin::Source)
                .collect::<Vec<_>>();

            let [implementation] = implementations.as_slice() else {
                panic!("fixture must declare one named trait implementation: {implementations:?}");
            };

            let [implementation_parameter] = implementation.generic_type_parameters() else {
                panic!("fixture implementation must infer one type parameter");
            };

            Self {
                requirement: requirement.key,
                implementation: implementation.id().into(),
                implementation_parameter: GenericParameterSymbolId::Type(*implementation_parameter),
                boolean: requirement.boolean,
            }
        }
    }

    struct CandidateRequirement {
        key: ImplementationRequirementKey,
        boolean: bray_symbols::TypeId,
    }

    fn candidate_requirement(compilation: &Compilation) -> CandidateRequirement {
        let symbols = compilation
            .symbol_graph()
            .unwrap_or_else(|error| panic!("symbol graph must be available: {error:?}"));

        let values = compilation
            .semantic_value_store()
            .unwrap_or_else(|error| panic!("semantic values must be available: {error:?}"));

        let structures = symbols
            .structures()
            .iter()
            .filter(|symbol| symbol.origin() == SymbolOrigin::Source)
            .collect::<Vec<_>>();

        let [structure] = structures.as_slice() else {
            panic!("fixture must declare one source structure: {structures:?}");
        };

        let traits = symbols
            .traits()
            .iter()
            .filter(|symbol| symbol.origin() == SymbolOrigin::Source)
            .collect::<Vec<_>>();

        let [trait_symbol] = traits.as_slice() else {
            panic!("fixture must declare one source trait: {traits:?}");
        };

        let boolean_symbol = symbols
            .compiler_known_provider()
            .role_registry()
            .representation_symbol::<StructSymbolId>(RepresentationRole::ScalarBool)
            .unwrap_or_else(|| panic!("compiler-known bool must be available"));

        let boolean = named_type(values, boolean_symbol, [], []);

        let subject = named_type(
            values,
            structure.id(),
            structure
                .generic_type_parameters()
                .iter()
                .copied()
                .map(GenericParameterSymbolId::Type),
            [GenericArgument::Type(boolean)],
        );

        let trait_substitution = substitution(
            values,
            trait_symbol.id().into(),
            trait_symbol
                .generic_type_parameters()
                .iter()
                .copied()
                .map(GenericParameterSymbolId::Type),
            [GenericArgument::Type(boolean)],
        );

        let trait_application = values
            .intern_trait_application(TraitApplicationData::new(trait_symbol.id(), trait_substitution))
            .unwrap_or_else(|error| panic!("trait application must be valid: {error:?}"));

        CandidateRequirement {
            key: ImplementationRequirementKey::new(subject, trait_application),
            boolean,
        }
    }

    fn named_type(
        values: &bray_symbols::SemanticValueStore,
        definition: StructSymbolId,
        parameters: impl IntoIterator<Item = GenericParameterSymbolId>,
        arguments: impl IntoIterator<Item = GenericArgument>,
    ) -> bray_symbols::TypeId {
        let substitution = substitution(values, definition.into(), parameters, arguments);

        values
            .intern_type(TypeData::Named {
                definition: NamedTypeSymbolId::Struct(definition),
                substitution,
            })
            .unwrap_or_else(|error| panic!("named type must be valid: {error:?}"))
    }

    fn substitution(
        values: &bray_symbols::SemanticValueStore,
        owner: bray_symbols::AnySymbolId,
        parameters: impl IntoIterator<Item = GenericParameterSymbolId>,
        arguments: impl IntoIterator<Item = GenericArgument>,
    ) -> bray_symbols::GenericSubstitutionId {
        let owner =
            GenericOwnerId::try_new(owner).unwrap_or_else(|| panic!("fixture substitution owner must be generic"));

        let substitution = GenericSubstitutionData::try_new(owner, parameters, arguments)
            .unwrap_or_else(|error| panic!("fixture substitution must be valid: {error:?}"));

        values
            .intern_generic_substitution(substitution)
            .unwrap_or_else(|error| panic!("fixture substitution must be interned: {error:?}"))
    }

    fn target_gated_implementations(target_property: &str) -> String {
        format!(
            r#"@target({target_property})
module app
{{
    impl WrapperConverts = Wrapper<T>(Converts<T>) with(true)
    {{
    }}
}}

module app
{{
    trait Converts<T>
    {{
    }}

    struct Wrapper<T>
    {{
    }}
}}
"#
        )
    }
}
