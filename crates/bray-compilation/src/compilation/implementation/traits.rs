use std::collections::{BTreeMap, BTreeSet};

use bray_binder::{BindingQueryContext, SymbolQueryProvider};
use bray_diagnostics::{DiagnosticBag, DiagnosticResult};
use bray_package_interface::{
    ImplementationOutline, ImportedInterfaceSymbolResolver, InterfaceSemanticInternError, InterfaceSymbolReference,
    InterfaceSymbolResolver,
};
use bray_symbols::{
    AnySymbolId, ExactSymbolId, ImplementationCoherenceDomainKey, ImplementationCoherenceQuery,
    ImplementationParticipationKind, ImplementationSymbolId, ImportedInterfaceId, InterfaceSymbolId, SymbolKey,
    SymbolQueryRequest, TraitSymbolId,
};

use crate::compilation::Compilation;
use crate::compilation::binder::binding_query_error;
use crate::compilation::imported::{semantic_content_diagnostics, validation_diagnostics};
use crate::fact::{CancellationToken, CompilationFactKey, FactQueryError};

/// Where a participating implementation comes from.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
enum ImplementationOrigin {
    Source,
    BuiltIn,
    Package(ImportedInterfaceId),
}

#[derive(Debug, Hash)]
pub(super) struct TraitImplementation {
    pub(super) key: SymbolKey,
    pub(super) implementation: ImplementationSymbolId,
    origin: ImplementationOrigin,
}

/// Which trait each participating implementation implements. It answers which headers a question needs, so that nothing
/// reads the others.
#[derive(Debug, Default, Hash)]
pub(in crate::compilation) struct ImplementedTraits {
    /// The implementations of each trait in key order.
    implementations: BTreeMap<TraitSymbolId, Vec<TraitImplementation>>,
    traits: BTreeMap<ImplementationSymbolId, TraitSymbolId>,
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

        // The coherence-domain key owns its package identity beyond this compilation borrow.
        let domain = ImplementationCoherenceDomainKey::new(self.package_identity().clone());
        let participation = self.implementation_participation_with_cancellation(domain, cancellation)?;

        let participants = participation.value().implementations();

        let mut result = ImplementedTraits::default();
        let mut origins = Vec::with_capacity(participants.len());
        let mut imported = BTreeMap::<_, Vec<_>>::new();
        let mut conditional_overlaps = BTreeSet::new();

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

            origins.push(match participant.evidence().kind() {
                ImplementationParticipationKind::CompilerKnown => ImplementationOrigin::BuiltIn,
                ImplementationParticipationKind::Declared | ImplementationParticipationKind::Using => {
                    ImplementationOrigin::Source
                }
            });

            let coherence = context
                .resolve_symbol_query(SymbolQueryRequest::<ImplementationCoherenceQuery>::new(implementation))
                .map_err(binding_query_error)?;

            // An implementation of an unknown trait has an error of its own.
            if let Some(application) = coherence.value().trait_application() {
                let definition = context.semantic_values().trait_application_data(application).definition();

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

            result.implementations.entry(definition).or_default().push(TraitImplementation {
                // The key shares its contents with the participation.
                key: participant.key().clone(),
                implementation: participant.implementation(),
                origin,
            });
        }

        Ok(DiagnosticResult::new(result, DiagnosticBag::merged_all(&diagnostics)))
    }

    /// Returns the traits of the given implementations of a package, and which of all its implementations overlap apart
    /// from a constraint.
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

    for ((_, implementation), reference) in implementations.iter().zip(outline.traits()) {
        let definition = match definitions.get(reference) {
            Some(definition) => *definition,
            None => {
                let definition = resolve(resolver, reference, TraitSymbolId::try_from_any)?;

                definitions.insert(reference, definition);

                definition
            }
        };

        result.traits.push((*implementation, definition));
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
