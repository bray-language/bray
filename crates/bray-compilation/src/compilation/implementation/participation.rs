use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use bray_binder::BindingQueryContext;
use bray_declarations::SyntaxAnchor;
use bray_diagnostics::DiagnosticResult;
use bray_symbols::{
    AnySymbolId, AvailableCompilerKnownSymbols, ImplementationCoherenceDomainKey, ImplementationParticipationEvidence,
    ImplementationParticipationKind, ImplementationParticipationQuery, ImplementationParticipationSet,
    ImplementationSymbolId, NameAccess, ParticipatingImplementation, SymbolGraph, SymbolOrigin,
};

use super::coverage::{CoveredImplementations, module_surface};
use crate::compilation::Compilation;
use crate::compilation::binder::binding_query_error;
use crate::fact::{CancellationToken, CompilationFactKey, FactQueryError};

pub(super) fn participant_source_anchor(
    participant: &ParticipatingImplementation,
    symbols: &SymbolGraph,
) -> Option<SyntaxAnchor> {
    match participant.evidence().kind() {
        ImplementationParticipationKind::Declared => {
            symbols.declaration_syntax_anchor(participant.implementation().into_any())
        }
        ImplementationParticipationKind::Using => participant.evidence().using_declarations().first().copied(),
        ImplementationParticipationKind::CompilerKnown => None,
    }
}

impl Compilation {
    /// Returns the implementations participating in one package coherence domain.
    pub fn implementation_participation(
        &self,
        domain: ImplementationCoherenceDomainKey,
    ) -> Result<
        Arc<DiagnosticResult<<ImplementationParticipationQuery as bray_symbols::SemanticQueryContract>::Value>>,
        FactQueryError,
    > {
        self.implementation_participation_with_cancellation(domain, &self.state.cancellation)
    }

    /// Returns the implementations that participate in the coherence domain of this package.
    pub(in crate::compilation) fn participating_implementations(
        &self,
        cancellation: &CancellationToken,
    ) -> Result<BTreeSet<ImplementationSymbolId>, FactQueryError> {
        let domain = ImplementationCoherenceDomainKey::new(self.package_identity().clone());
        let participation = self.implementation_participation_with_cancellation(domain, cancellation)?;

        Ok(participation
            .value()
            .implementations()
            .iter()
            .map(|participant| participant.implementation())
            .collect())
    }

    pub(in crate::compilation) fn implementation_participation_with_cancellation(
        &self,
        domain: ImplementationCoherenceDomainKey,
        cancellation: &CancellationToken,
    ) -> Result<
        Arc<DiagnosticResult<<ImplementationParticipationQuery as bray_symbols::SemanticQueryContract>::Value>>,
        FactQueryError,
    > {
        if domain.package() != self.package_identity() {
            return Err(crate::compilation::SemanticQueryFailure::contract(
                crate::compilation::SemanticQueryContext::ImplementationDomain(domain.clone()),
                crate::compilation::SemanticQueryViolation::PackageMismatch {
                    expected: self.package_identity().clone(),
                    actual: domain.package().clone(),
                },
            )
            .into());
        }

        // The cache and runtime each own the domain identity after this request returns.
        let cell = self.state.implementation_participation.cell(domain.clone());

        let semantic_key = CompilationFactKey::ImplementationParticipation(domain.clone());

        let result = cell.get_or_compute(&self.state.fact_runtime, semantic_key, cancellation, || {
            self.compute_implementation_participation(domain, cancellation).map(Arc::new)
        })?;

        // The caller owns the immutable publication independently of the map cell.
        Ok(Arc::clone(result))
    }

    fn compute_implementation_participation(
        &self,
        domain: ImplementationCoherenceDomainKey,
        cancellation: &CancellationToken,
    ) -> Result<
        DiagnosticResult<<ImplementationParticipationQuery as bray_symbols::SemanticQueryContract>::Value>,
        FactQueryError,
    > {
        cancellation.check()?;

        let symbols = self.symbol_graph()?;
        let available_compiler_known = self.available_compiler_known_symbols();
        let mut participating = Vec::new();

        let implementations = symbols
            .unnamed_trait_implementations()
            .iter()
            .map(|implementation| {
                (
                    implementation.key(),
                    ImplementationSymbolId::from(implementation.id()),
                    implementation.origin(),
                )
            })
            .chain(symbols.named_trait_implementations().iter().map(|implementation| {
                (
                    implementation.key(),
                    ImplementationSymbolId::from(implementation.id()),
                    implementation.origin(),
                )
            }));

        for (key, implementation, origin) in implementations {
            cancellation.check()?;

            let Some(evidence) = participation_evidence(origin, implementation, available_compiler_known) else {
                continue;
            };

            // The published result owns its stable key independently of the symbol graph borrow.
            let participant = participating_implementation(key.clone(), implementation, evidence)?;

            participating.push(participant);
        }

        participating.extend(self.imported_implementations(symbols, cancellation)?);

        let participation =
            ImplementationParticipationSet::try_new(domain.clone(), participating).unwrap_or_else(|cause| {
                panic!(
                    "semantic ImplementationParticipation construction failed: domain={:?}, cause={:?}",
                    domain, cause
                )
            });

        Ok(DiagnosticResult::without_diagnostics(participation))
    }

    /// Returns the implementations of other packages that participate: those that the `using` declarations of this
    /// package cover, and the recognized ones of the standard library.
    fn imported_implementations(
        &self,
        symbols: &SymbolGraph,
        cancellation: &CancellationToken,
    ) -> Result<Vec<ParticipatingImplementation>, FactQueryError> {
        let context = self.binding_context(cancellation)?;
        let declarations = self.product_source_graph()?.declarations();

        let mut usings = BTreeMap::<_, Vec<SyntaxAnchor>>::new();

        for module in symbols
            .modules()
            .iter()
            .filter(|module| module.origin() == SymbolOrigin::Source)
        {
            cancellation.check()?;

            for using in module_surface(&context, module.id())?.value().usings() {
                let declaration = declarations
                    .declaration(using.declaration())
                    .expect("validated using has a declaration");

                usings
                    .entry((using.target(), using.permits_internal_access()))
                    .or_default()
                    .push(declaration.syntax_anchor());
            }
        }

        // Without a `using`, nothing of another package can need an implementation, so no interface has to load.
        if usings.is_empty() {
            return Ok(Vec::new());
        }

        let recognized = self.recognized_implementations(cancellation)?;
        let mut covered = CoveredImplementations::new(&context);
        let mut anchors = BTreeMap::<ImplementationSymbolId, BTreeSet<SyntaxAnchor>>::new();

        for ((target, permits_internal), declarations) in usings {
            cancellation.check()?;

            let access = if permits_internal {
                NameAccess::Internal
            } else {
                NameAccess::Public
            };

            for implementation in covered.by(target, access)? {
                anchors.entry(implementation).or_default().extend(&declarations);
            }
        }

        let used = anchors
            .into_iter()
            .filter(|(implementation, _)| !recognized.contains(implementation))
            .map(|(implementation, anchors)| {
                let evidence = ImplementationParticipationEvidence::using(anchors)
                    .expect("a covered implementation has ordered using declarations");

                (implementation, evidence)
            });

        recognized
            .iter()
            .map(|implementation| (*implementation, ImplementationParticipationEvidence::compiler_known()))
            .chain(used)
            .map(|(implementation, evidence)| {
                let key = context
                    .symbol_key(implementation.into_any())
                    .map_err(binding_query_error)?
                    .expect("an implementation of an imported module has a key");

                // The published result owns its stable key independently of the imported skeleton.
                participating_implementation(key.clone(), implementation, evidence)
            })
            .collect()
    }

    /// Returns the trait implementations of the standard library that the language recognizes, such as those for scalar
    /// types. They participate without a `using`, like built-in ones.
    fn recognized_implementations(
        &self,
        cancellation: &CancellationToken,
    ) -> Result<BTreeSet<ImplementationSymbolId>, FactQueryError> {
        let Some(recognition) = self.imported_standard_library_recognition(cancellation)? else {
            return Ok(BTreeSet::new());
        };

        Ok(recognition
            .available
            .declarations()
            .iter()
            .filter_map(|declaration| match declaration.symbol() {
                AnySymbolId::NamedTraitImplementation(implementation) => Some(implementation.into()),
                _ => None,
            })
            .collect())
    }
}

fn participating_implementation(
    key: bray_symbols::SymbolKey,
    implementation: ImplementationSymbolId,
    evidence: ImplementationParticipationEvidence,
) -> Result<ParticipatingImplementation, FactQueryError> {
    // Retain the stable key so a rejected construction can report its actual symbol kind.
    ParticipatingImplementation::try_new(key.clone(), implementation, evidence).ok_or_else(|| {
        let symbol = implementation.into_any();

        let violation = if matches!(implementation, ImplementationSymbolId::Inherent(_)) {
            crate::compilation::SemanticQueryViolation::UnexpectedSymbolKind {
                expected: crate::compilation::SemanticSymbolCategory::TraitImplementation,
                actual: symbol.kind(),
            }
        } else {
            crate::compilation::SemanticQueryViolation::SymbolKindMismatch {
                expected: symbol.kind(),
                actual: key.kind(),
            }
        };

        crate::compilation::SemanticQueryFailure::contract(
            crate::compilation::SemanticQueryContext::Symbol(symbol),
            violation,
        )
        .into()
    })
}

fn participation_evidence(
    origin: SymbolOrigin,
    implementation: ImplementationSymbolId,
    available_compiler_known: &AvailableCompilerKnownSymbols,
) -> Option<ImplementationParticipationEvidence> {
    match origin {
        SymbolOrigin::Source => Some(ImplementationParticipationEvidence::declared()),
        // A built-in implementation whose members the compiler supplies participates like any other built-in one.
        SymbolOrigin::CompilerKnown | SymbolOrigin::CompilerProvided
            if available_compiler_known.contains(implementation.into_any()) =>
        {
            Some(ImplementationParticipationEvidence::compiler_known())
        }
        SymbolOrigin::CompilerKnown | SymbolOrigin::CompilerProvided => None,
        SymbolOrigin::Imported | SymbolOrigin::Synthesized => None,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use bray_symbols::{
        ImplementationCoherenceDomainKey, ImplementationParticipationEvidence, ImplementationParticipationKind,
        ImplementationSymbolId,
    };
    use bray_syntax::{SyntaxText, UsingDeclarationSyntax};

    use crate::fact::{CompilationFactKey, FactCellTestEvent};
    use crate::test_support::{FactTestGate, compilation, encoded_semantic_dependency, package_identity, source_input};
    use crate::{Compilation, CompilationRequest};

    const IMPLEMENTATIONS: &str = r#"module app;

trait Provides
{
}

struct First
{
}

struct Second
{
}

impl FirstProvides = First(Provides)
{
}

impl Second(Provides)
{
}

impl First
{
}
"#;

    #[test]
    fn participation_includes_supported_origins_in_canonical_order() {
        let compilation = compilation(IMPLEMENTATIONS);
        let domain = domain();

        let result = compilation
            .implementation_participation(domain.clone())
            .unwrap_or_else(|error| panic!("participation result must publish: {error:?}"));

        assert!(result.diagnostics().is_empty());
        assert_eq!(result.value().domain(), &domain);

        let implementations = result.value().implementations();

        assert!(implementations.windows(2).all(|pair| pair[0].key() < pair[1].key()));

        assert_eq!(
            implementations
                .iter()
                .filter(|implementation| {
                    implementation.evidence() == &ImplementationParticipationEvidence::declared()
                })
                .count(),
            2
        );

        assert!(implementations.iter().any(|implementation| {
            implementation.evidence() == &ImplementationParticipationEvidence::compiler_known()
        }));

        assert!(
            implementations.iter().all(|implementation| {
                !matches!(implementation.implementation(), ImplementationSymbolId::Inherent(_))
            })
        );
    }

    #[test]
    fn usings_of_a_module_without_a_name_do_not_stop_the_check() {
        for source in [
            "module; using b;",
            "module; using b(;",
            "module app; module { using b; }",
        ] {
            let compilation = compilation(source);

            compilation
                .implementation_participation(domain())
                .unwrap_or_else(|error| panic!("{source}: participation result must publish: {error:?}"));

            assert!(compilation.check_diagnostics().has_errors(), "{source}");
        }
    }

    #[test]
    fn participation_rejects_an_unselected_coherence_domain() {
        let compilation = compilation(IMPLEMENTATIONS);

        let package = bray_symbols::PackageIdentity::try_new("other.package")
            .unwrap_or_else(|| panic!("test package identity must be valid"));

        let domain = ImplementationCoherenceDomainKey::new(package.clone());

        let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            compilation.implementation_participation(domain)
        }))
        .expect_err("compiler invariant must panic");

        let message = bray_testing::panic_payload_text(panic.as_ref());

        assert!(message.contains("PackageMismatch"));
        assert!(message.contains("other.package"));
        assert!(message.contains("test.package"));
    }

    #[test]
    fn repeated_and_concurrent_requests_share_one_publication() {
        let compilation = Arc::new(compilation(IMPLEMENTATIONS));
        let domain = domain();
        let gate = FactTestGate::holding(FactCellTestEvent::Computing);

        compilation
            .state
            .implementation_participation
            .cell(domain.clone())
            .set_test_observer(gate.observer())
            .unwrap_or_else(|error| panic!("participation observer must attach: {error:?}"));

        let (first, second) = std::thread::scope(|scope| {
            let first_compilation = Arc::clone(&compilation);
            let first_domain = domain.clone();

            let first = scope.spawn(move || first_compilation.implementation_participation(first_domain));

            gate.wait_until_observed(FactCellTestEvent::Computing, 1);

            let second_compilation = Arc::clone(&compilation);

            let second = scope.spawn(move || second_compilation.implementation_participation(domain));

            gate.wait_until_observed(FactCellTestEvent::Waiting, 1);
            gate.release();

            (
                first
                    .join()
                    .unwrap_or_else(|_| panic!("first participation thread must not panic")),
                second
                    .join()
                    .unwrap_or_else(|_| panic!("second participation thread must not panic")),
            )
        });

        let first = first.unwrap_or_else(|error| panic!("first request must succeed: {error:?}"));

        let second = second.unwrap_or_else(|error| panic!("second request must succeed: {error:?}"));

        assert!(Arc::ptr_eq(&first, &second));
    }

    #[test]
    fn compiler_known_participants_follow_the_selected_target() {
        let compilation = compilation("module app;");
        let domain = domain();

        let result = compilation
            .implementation_participation(domain.clone())
            .unwrap_or_else(|error| panic!("participation result must publish: {error:?}"));

        assert!(!result.value().implementations().is_empty());

        let available = compilation.available_compiler_known_symbols();

        for participant in result.value().implementations() {
            assert_eq!(participant.evidence(), &ImplementationParticipationEvidence::compiler_known());

            assert!(available.contains(participant.implementation().into_any()));
        }

        let dependencies = compilation
            .state
            .fact_runtime
            .input_dependencies(&CompilationFactKey::ImplementationParticipation(domain))
            .unwrap_or_else(|error| panic!("participation dependencies must be readable: {error:?}"))
            .unwrap_or_else(|| panic!("participation result must be published"));

        assert!(dependencies.contains(&crate::fact::CompilationInputKey::SelectedTarget));
    }

    #[test]
    fn dependency_interfaces_do_not_contribute_or_get_demanded() {
        let fixture = bray_package_interface::test_support::encoded_semantic_test_interface();

        let request = CompilationRequest::new(package_identity(), vec![source_input("module app;", 0)])
            .with_dependency_interfaces([encoded_semantic_dependency(&fixture)]);

        let with_dependency = Compilation::load(request);

        let baseline = compilation("module app;")
            .implementation_participation(domain())
            .unwrap_or_else(|error| panic!("baseline participation must publish: {error:?}"));

        assert!(
            with_dependency
                .state
                .loaded_dependency_interfaces
                .iter()
                .all(|interface| interface.get().is_none())
        );

        let result = with_dependency
            .implementation_participation(domain())
            .unwrap_or_else(|error| panic!("participation result must publish: {error:?}"));

        assert_eq!(result.as_ref(), baseline.as_ref());

        assert!(
            with_dependency
                .state
                .loaded_dependency_interfaces
                .iter()
                .all(|interface| interface.get().is_none())
        );
    }

    #[test]
    fn explicit_imported_implementation_usings_publish_identity_visibility_and_anchor() {
        let compilation = compilation_with_dependency(concat!(
            "module app;\n",
            "using internal example.dependency.templates.RecordContract;\n",
        ));

        let first = compilation
            .implementation_participation(domain())
            .unwrap_or_else(|error| panic!("participation result must publish: {error:?}"));

        let second = compilation
            .implementation_participation(domain())
            .unwrap_or_else(|error| panic!("participation result must remain available: {error:?}"));

        assert!(Arc::ptr_eq(&first, &second));
        assert!(first.diagnostics().is_empty());

        let explicitly_imported = first
            .value()
            .implementations()
            .iter()
            .filter(|implementation| implementation.evidence().kind() == ImplementationParticipationKind::Using)
            .collect::<Vec<_>>();

        let [implementation] = explicitly_imported.as_slice() else {
            panic!("one explicitly imported implementation must participate");
        };

        assert!(matches!(implementation.implementation(), ImplementationSymbolId::NamedTrait(_)));

        let [anchor] = implementation.evidence().using_declarations() else {
            panic!("explicit participation must retain its using declaration");
        };

        let declaration = anchor
            .find_descendant::<UsingDeclarationSyntax>(|anchor| compilation.syntax(anchor))
            .unwrap_or_else(|| panic!("using declaration anchor must remain resolvable"));

        assert!(declaration.internal_keyword().is_some());

        assert_eq!(declaration.path().full_text(), "example.dependency.templates.RecordContract");

        assert!(
            compilation.check_diagnostics().is_empty(),
            "activation of an imported implementation is meaningful usage: {:?}",
            compilation.check_diagnostics()
        );
    }

    #[test]
    fn the_using_of_a_function_does_not_activate_implementations() {
        let compilation = compilation_with_dependency("module app;\nusing example.dependency.templates.run;\n");

        let participation = compilation
            .implementation_participation(domain())
            .unwrap_or_else(|error| panic!("participation result must publish: {error:?}"));

        assert!(participation.diagnostics().is_empty());

        assert!(
            participation
                .value()
                .implementations()
                .iter()
                .all(|implementation| { implementation.evidence().kind() != ImplementationParticipationKind::Using })
        );
    }

    fn compilation_with_dependency(source: &str) -> Compilation {
        let fixture = bray_package_interface::test_support::encoded_semantic_test_interface();

        let request = CompilationRequest::new(package_identity(), vec![source_input(source, 0)])
            .with_dependency_interfaces([encoded_semantic_dependency(&fixture)]);

        Compilation::load(request)
    }

    fn domain() -> ImplementationCoherenceDomainKey {
        ImplementationCoherenceDomainKey::new(package_identity())
    }
}
