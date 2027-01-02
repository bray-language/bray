use std::collections::{BTreeMap, BTreeSet};

use bray_diagnostics::{DiagnosticBag, DiagnosticResult};
use bray_package_interface::{
    ImplementationOutline, ImportedInterfaceSymbolResolver, InterfaceSemanticInternError, InterfaceSymbolReference,
    InterfaceSymbolResolver,
};
use bray_symbols::{
    AnySymbolId, ExactSymbolId, ImplementationParticipationKind, ImplementationSymbolId, ImportedInterfaceId,
    InterfaceSymbolId, NamedTypeSymbolId, SymbolKey, TraitSymbolId,
};
use bray_syntax::{StructConstructionBodySyntax, SyntaxCast, SyntaxWalkControl, SyntaxWalkEvent, walk_syntax_node};

use super::index::SubjectBucket;
use crate::compilation::Compilation;
use crate::compilation::binder::{binding_query_error, implemented_source_trait, part_parameter};
use crate::compilation::imported::{semantic_content_diagnostics, validation_diagnostics};
use crate::fact::{CancellationToken, CompilationFactKey, FactQueryError};

/// Where a participating implementation comes from.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
enum ImplementationOrigin {
    Source,
    BuiltIn,
    Package(ImportedInterfaceId),
}

#[derive(Debug, Hash, PartialEq)]
pub(super) struct TraitImplementation {
    pub(super) key: SymbolKey,
    pub(super) implementation: ImplementationSymbolId,
    /// The form of the type that it is for, when that is known without its header.
    pub(super) subject: Option<SubjectBucket>,
    origin: ImplementationOrigin,
}

/// Which trait each participating implementation implements. It answers which headers a question needs, so that nothing
/// reads the others.
#[derive(Debug, Default, Hash, PartialEq)]
pub(in crate::compilation) struct ImplementedTraits {
    /// The implementations of each trait in key order.
    implementations: BTreeMap<TraitSymbolId, Vec<TraitImplementation>>,
    traits: BTreeMap<ImplementationSymbolId, TraitSymbolId>,
    /// The first implementation with `@parts` of each trait.
    for_parts: BTreeMap<TraitSymbolId, ImplementationSymbolId>,
    /// The implementations with `@parts` that construct a value from its parts.
    constructing: BTreeSet<ImplementationSymbolId>,
    /// Pairs that another package found to overlap apart from a constraint. The smaller identity comes first.
    conditional_overlaps: BTreeSet<[ImplementationSymbolId; 2]>,
}

impl ImplementedTraits {
    pub(in crate::compilation) fn traits(&self) -> impl Iterator<Item = TraitSymbolId> {
        self.implementations.keys().copied()
    }

    pub(in crate::compilation) fn trait_of(&self, implementation: ImplementationSymbolId) -> Option<TraitSymbolId> {
        self.traits.get(&implementation).copied()
    }

    pub(super) fn is_imported(&self, implementation: ImplementationSymbolId) -> bool {
        self.trait_of(implementation).is_some_and(|definition| {
            self.implementations(definition).iter().any(|candidate| {
                candidate.implementation == implementation
                    && matches!(candidate.origin, ImplementationOrigin::Package(_))
            })
        })
    }

    pub(super) fn implementations(&self, definition: TraitSymbolId) -> &[TraitImplementation] {
        self.implementations.get(&definition).map_or(&[], Vec::as_slice)
    }

    /// Returns the implementations of a trait that this package declares.
    pub(super) fn source_implementations(
        &self,
        definition: TraitSymbolId,
    ) -> impl Iterator<Item = &TraitImplementation> {
        self.implementations(definition)
            .iter()
            .filter(|implementation| implementation.origin == ImplementationOrigin::Source)
    }

    /// Returns the implementation with `@parts` of a trait. Several of them overlap, which is an error.
    pub(in crate::compilation) fn for_parts(&self, definition: TraitSymbolId) -> Option<ImplementationSymbolId> {
        self.for_parts.get(&definition).copied()
    }

    /// Whether an implementation with `@parts` constructs a value from its parts. Only structs and unions have such a
    /// construction, because it names the type of the value.
    pub(in crate::compilation) fn constructs_from_parts(&self, implementation: ImplementationSymbolId) -> bool {
        self.constructing.contains(&implementation)
    }

    /// Returns the traits with two implementations that this package has to compare.
    pub(super) fn compared_traits(&self) -> impl Iterator<Item = TraitSymbolId> {
        let conditional = self
            .conditional_overlaps
            .iter()
            .filter_map(|[first, _]| self.trait_of(*first))
            .collect::<BTreeSet<_>>();

        self.implementations
            .iter()
            .filter(move |(definition, implementations)| {
                let has_source = implementations
                    .iter()
                    .any(|implementation| implementation.origin == ImplementationOrigin::Source);

                let mut packages = implementations
                    .iter()
                    .map(|implementation| implementation.origin)
                    .filter(|origin| matches!(origin, ImplementationOrigin::Package(_)));

                let first = packages.next();

                has_source || packages.any(|origin| Some(origin) != first) || conditional.contains(definition)
            })
            .map(|(definition, _)| *definition)
    }

    /// Whether this package has to compare two implementations of a trait, given by their positions.
    ///
    /// The check of an imported package already compared its implementations with each other and with the built-in ones.
    /// Only a constraint can have another answer here.
    pub(super) fn needs_comparison(&self, definition: TraitSymbolId, first: usize, second: usize) -> bool {
        use ImplementationOrigin::{BuiltIn, Package, Source};

        let implementations = self.implementations(definition);

        let [first, second] = [&implementations[first], &implementations[second]];

        match [first.origin, second.origin] {
            [Source, _] | [_, Source] => true,
            [BuiltIn, BuiltIn] => false,
            [Package(left), Package(right)] if left != right => true,
            [Package(_), _] | [_, Package(_)] => self
                .conditional_overlaps
                .contains(&ordered_pair(first.implementation, second.implementation)),
        }
    }
}

fn ordered_pair(first: ImplementationSymbolId, second: ImplementationSymbolId) -> [ImplementationSymbolId; 2] {
    if first < second {
        [first, second]
    } else {
        [second, first]
    }
}

impl Compilation {
    pub(in crate::compilation) fn implemented_traits(
        &self,
        cancellation: &CancellationToken,
    ) -> Result<&DiagnosticResult<ImplementedTraits>, FactQueryError> {
        self.query_with_cancellation(
            CompilationFactKey::ImplementedTraits,
            &self.state.implemented_traits,
            cancellation,
            |cancellation| self.compute_implemented_traits(cancellation),
        )
    }

    fn compute_implemented_traits(
        &self,
        cancellation: &CancellationToken,
    ) -> Result<DiagnosticResult<ImplementedTraits>, FactQueryError> {
        let context = self.binding_context(cancellation)?;
        let participation = self.participating_implementations(cancellation)?;

        let participants = participation.value().implementations();
        let compiler_known = self.available_compiler_known_symbols().provider();

        let mut result = ImplementedTraits::default();
        let mut origins = Vec::with_capacity(participants.len());
        let mut imported = BTreeMap::<_, Vec<_>>::new();
        let mut conditional_overlaps = BTreeSet::new();
        let mut subjects = BTreeMap::new();

        for participant in participants {
            cancellation.check()?;

            let implementation = participant.implementation();

            if let Some(address) = context
                .imported_semantic_address(implementation.into_any())
                .map_err(binding_query_error)?
            {
                origins.push(ImplementationOrigin::Package(address.interface()));

                imported
                    .entry(address.interface())
                    .or_default()
                    .push((address.symbol(), implementation));

                continue;
            }

            let (origin, definition) = match participant.evidence().kind() {
                ImplementationParticipationKind::CompilerKnown => {
                    (ImplementationOrigin::BuiltIn, compiler_known.implemented_trait(implementation))
                }
                ImplementationParticipationKind::Declared | ImplementationParticipationKind::Using => (
                    ImplementationOrigin::Source,
                    implemented_source_trait(&context, implementation).map_err(binding_query_error)?,
                ),
            };

            origins.push(origin);

            if let Some(definition) = definition {
                result.traits.insert(implementation, definition);
            }
        }

        // The bags share their reports with the results that they come from.
        let mut diagnostics = vec![participation.diagnostics().clone()];

        // Only an implementation from elsewhere can satisfy a constraint that nothing satisfied in the package itself.
        let is_alone = imported.len() == 1 && !origins.contains(&ImplementationOrigin::Source);

        for (interface, implementations) in imported {
            let (outline, reports) = self
                .imported_implementation_outline(interface, &implementations, cancellation)?
                .into_parts();

            result.traits.extend(outline.traits);
            subjects.extend(outline.subjects);
            result.constructing.extend(outline.constructing);
            diagnostics.push(reports);

            if !is_alone {
                conditional_overlaps.extend(outline.conditional_overlaps);
            }
        }

        // An implementation that doesn't participate overlaps with nothing here.
        conditional_overlaps
            .retain(|pair| pair.iter().all(|implementation| result.traits.contains_key(implementation)));

        result.conditional_overlaps = conditional_overlaps;

        for (participant, origin) in participants.iter().zip(origins) {
            let Some(definition) = result.trait_of(participant.implementation()) else {
                continue;
            };

            let mut subject = subjects.get(&participant.implementation()).copied();

            if part_parameter(&context, participant.implementation())
                .map_err(binding_query_error)?
                .is_some()
            {
                result.for_parts.entry(definition).or_insert(participant.implementation());
                subject = Some(SubjectBucket::AnyParts);

                if origin == ImplementationOrigin::Source
                    && self.source_constructs_from_parts(participant.implementation())?
                {
                    result.constructing.insert(participant.implementation());
                }
            }

            result.implementations.entry(definition).or_default().push(TraitImplementation {
                // The key shares its contents with the participation.
                key: participant.key().clone(),
                implementation: participant.implementation(),
                subject,
                origin,
            });
        }

        Ok(DiagnosticResult::new(result, DiagnosticBag::merged_all(&diagnostics)))
    }

    /// Whether an implementation of this package has a construction such as `T { each part in parts self { ... } }`.
    ///
    /// The answer depends on the whole source. Only a query whose value rarely changes may ask for it.
    fn source_constructs_from_parts(&self, implementation: ImplementationSymbolId) -> Result<bool, FactQueryError> {
        let anchor = self
            .symbol_graph()?
            .declaration_syntax_anchor(implementation.into_any())
            .unwrap_or_else(|| panic!("an implementation of a source has a declaration: {implementation:?}"));

        // The surface hides what a body holds.
        let source = self.source_tree(anchor.source_id());

        let declaration = anchor
            .find_node(|_| source)
            .unwrap_or_else(|| panic!("a source has the node of its declaration: {anchor:?}"));

        let mut constructs = false;

        walk_syntax_node(&declaration, |event| {
            if let SyntaxWalkEvent::EnterNode(node) = event
                && let Some(construction) = StructConstructionBodySyntax::cast_from(node)
                && construction.generator_iteration_expressions().next().is_some()
            {
                constructs = true;

                return SyntaxWalkControl::Stop;
            }

            SyntaxWalkControl::Continue
        });

        Ok(constructs)
    }

    /// Returns the traits and subjects of the given implementations of a package, and which of all its implementations
    /// overlap apart from a constraint.
    fn imported_implementation_outline(
        &self,
        interface: ImportedInterfaceId,
        implementations: &[(InterfaceSymbolId, ImplementationSymbolId)],
        cancellation: &CancellationToken,
    ) -> Result<DiagnosticResult<ImportedOutline>, FactQueryError> {
        cancellation.check()?;

        let loaded = self
            .loaded_dependency_interface_with_cancellation(interface, cancellation)?
            .and_then(|loaded| loaded.validated())
            .unwrap_or_else(|| panic!("an imported implementation has a valid interface: {interface:?}"));

        let input = self
            .dependency_interface_input(interface)
            .unwrap_or_else(|| panic!("a loaded interface has its input: {interface:?}"));

        let skeleton = self
            .imported_symbol_skeleton_result_with_cancellation(cancellation)?
            .value()
            .as_ref()
            .unwrap_or_else(|| panic!("an imported implementation has an imported symbol: {interface:?}"));

        let symbols = implementations.iter().map(|(symbol, _)| *symbol).collect::<Vec<_>>();

        let outline = match loaded.decode_implementation_outline(&symbols) {
            Ok(outline) => outline,
            Err(error) => {
                return Ok(DiagnosticResult::new(
                    ImportedOutline::default(),
                    validation_diagnostics(error, input),
                ));
            }
        };

        let resolver = self.imported_symbol_resolver(interface, skeleton, cancellation)?;

        Ok(match resolve_outline(&outline, implementations, &resolver) {
            Ok(outline) => DiagnosticResult::without_diagnostics(outline),
            Err(error) => DiagnosticResult::new(ImportedOutline::default(), semantic_content_diagnostics(error, input)),
        })
    }
}

/// The resolved outline of the implementations of a package.
#[derive(Default)]
struct ImportedOutline {
    traits: Vec<(ImplementationSymbolId, TraitSymbolId)>,
    subjects: Vec<(ImplementationSymbolId, SubjectBucket)>,
    constructing: Vec<ImplementationSymbolId>,
    conditional_overlaps: Vec<[ImplementationSymbolId; 2]>,
}

fn resolve_outline(
    outline: &ImplementationOutline,
    implementations: &[(InterfaceSymbolId, ImplementationSymbolId)],
    resolver: &ImportedInterfaceSymbolResolver<'_>,
) -> Result<ImportedOutline, InterfaceSemanticInternError> {
    // Many implementations share a trait.
    let mut definitions = BTreeMap::new();
    let mut result = ImportedOutline::default();

    for ((_, implementation), outlined) in implementations.iter().zip(outline.implementations()) {
        let reference = outlined.definition();

        let definition = match definitions.get(reference) {
            Some(definition) => *definition,
            None => {
                let definition = resolve(resolver, reference, TraitSymbolId::try_from_any)?;

                definitions.insert(reference, definition);

                definition
            }
        };

        result.traits.push((*implementation, definition));

        let subject = SubjectBucket::of_outlined(outlined, |reference| {
            resolve(resolver, reference, NamedTypeSymbolId::try_from_any)
        })?;

        result.subjects.push((*implementation, subject));

        if outlined.constructs_from_parts() {
            result.constructing.push(*implementation);
        }
    }

    for overlap in outline.conditional_overlaps() {
        let [first, second] = overlap.implementations();

        result.conditional_overlaps.push(ordered_pair(
            resolve(resolver, first, ImplementationSymbolId::try_from_any)?,
            resolve(resolver, second, ImplementationSymbolId::try_from_any)?,
        ));
    }

    Ok(result)
}

fn resolve<Id>(
    resolver: &ImportedInterfaceSymbolResolver<'_>,
    reference: &InterfaceSymbolReference,
    narrow: fn(AnySymbolId) -> Option<Id>,
) -> Result<Id, InterfaceSemanticInternError> {
    resolver
        .resolve(reference)
        .and_then(narrow)
        // The error owns the reference.
        .ok_or_else(|| InterfaceSemanticInternError::UnresolvedSymbol(reference.clone()))
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use bray_binder::{BindingQueryContext, SymbolQueryProvider};
    use bray_package_interface::InterfaceSemanticRecordKind;
    use bray_symbols::{
        ImplementationCoherenceQuery, ImplementationParticipationKind, ImplementationSymbolId, ProductKind,
        SymbolQueryRequest,
    };

    use super::SubjectBucket;
    use crate::fact::ImportedSemanticRecordKey;
    use crate::test_support::{compilation, core_library_dependency, package_identity, source_input};
    use crate::{Compilation, CompilationOptions, CompilationRequest, WorkerBudget};

    #[test]
    fn the_catalog_gives_a_built_in_implementation_the_trait_that_its_header_has() {
        let compilation = compilation("module app;");
        let cancellation = &compilation.state.cancellation;

        let context = compilation
            .binding_context(cancellation)
            .expect("a binding context must be available");

        let traits = compilation
            .implemented_traits(cancellation)
            .expect("the traits must be available");

        let participation = compilation
            .participating_implementations(cancellation)
            .expect("the participating implementations must be available");

        let mut built_in = participation
            .value()
            .implementations()
            .iter()
            .filter(|participant| participant.evidence().kind() == ImplementationParticipationKind::CompilerKnown)
            .filter(|participant| !matches!(participant.implementation(), ImplementationSymbolId::Inherent(_)))
            .peekable();

        assert!(built_in.peek().is_some());

        for participant in built_in {
            let request = SymbolQueryRequest::<ImplementationCoherenceQuery>::new(participant.implementation());
            let coherence = context.resolve_symbol_query(request).expect("a header must be available");

            let application = coherence
                .value()
                .trait_application()
                .expect("a built-in implementation has a trait");

            let expected = context.semantic_values().trait_application_data(application).definition();

            assert_eq!(
                traits.value().trait_of(participant.implementation()),
                Some(expected),
                "{:?}",
                participant.key()
            );
        }
    }

    #[test]
    fn the_outline_of_a_package_gives_an_implementation_the_subject_that_its_header_has() {
        let target = crate::SelectedTarget::baseline();

        let request = CompilationRequest::with_options(
            package_identity(),
            vec![source_input(
                "module app;\n\nusing core.bytes;\nusing core.format;\nusing core.string;\n",
                0,
            )],
            CompilationOptions::new(WorkerBudget::serial(), ProductKind::Library, target.clone()),
        )
        .with_dependency_interfaces([core_library_dependency(&target)]);

        let compilation = Compilation::load(request);
        let cancellation = &compilation.state.cancellation;
        let values = compilation.semantic_value_store().expect("values must be available");

        let context = compilation
            .binding_context(cancellation)
            .expect("a binding context must be available");

        let traits = compilation
            .implemented_traits(cancellation)
            .expect("the traits must be available");

        // The index comes from the outline, so it reads no header.
        for definition in traits.value().implementations.keys() {
            compilation
                .implementation_index(*definition, cancellation)
                .expect("an index must be available");
        }

        for implementation in traits.value().implementations.values().flatten() {
            let address = context
                .imported_semantic_address(implementation.implementation.into_any())
                .expect("the address must be available");

            if let Some(address) = address {
                let record = ImportedSemanticRecordKey::new(
                    address.interface(),
                    address.symbol(),
                    InterfaceSemanticRecordKind::Implementation,
                );

                assert_eq!(compilation.state.imported_semantics.is_published(&record), Ok(false));
            }
        }

        let mut kinds = HashSet::new();

        for implementation in traits.value().implementations.values().flatten() {
            let Some(subject) = implementation.subject else {
                continue;
            };

            let header = compilation
                .implementation_header(&context, &implementation.key, implementation.implementation)
                .expect("a header must be available");

            assert_eq!(subject, SubjectBucket::of_header(&header, values), "{:?}", implementation.key);

            kinds.insert(std::mem::discriminant(&subject));
        }

        // A parameter, a borrow of a parameter, a form and a borrow of a form.
        assert!(kinds.len() >= 4, "{kinds:?}");
    }
}
