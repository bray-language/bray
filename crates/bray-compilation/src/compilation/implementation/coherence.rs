use hashbrown::HashMap;
use std::collections::{BTreeMap, BTreeSet};

use bray_binder::NameAccess;
use bray_declarations::SyntaxAnchor;
use bray_diagnostics::{
    Diagnostic, DiagnosticArg, DiagnosticBag, DiagnosticImplementationOverloadProblem, DiagnosticKind, DiagnosticLabel,
    DiagnosticLabelKind, DiagnosticNote, DiagnosticNoteKind, DiagnosticRelatedLocation, DiagnosticRelatedLocationKind,
    DiagnosticResult, DiagnosticType,
};
use bray_symbols::{
    AnySymbolId, GenericSubstitutionId, ImplementationOverloadSymbolId, ImplementationParticipationKind,
    ImplementationSelectionCandidate, ImplementationSymbolId, ImportedSymbolSkeleton, MemberLookupResult,
    NamedTraitImplementationSymbolId, ParticipatingImplementation, SemanticValueStore, SemanticValueStoreError,
    SymbolGraph, SymbolOrigin, TraitSymbolId, TypeData, TypeId, diagnostic_symbol_kind,
};
use bray_syntax::{ImplementationOverloadDeclarationSyntax, PathSyntax};

use super::super::Compilation;
use super::ImplementationHeader;
use super::family::{FamilyHeaderProblem, ImplementationFamilyKey, ImplementationFamilySubject};
use super::participation::participant_source_anchor;
use crate::compilation::binder::{CompilationBindingContext, binding_query_error};
use crate::compilation::diagnostics::{source_diagnostic, symbol_diagnostic_identity};
use crate::compilation::overlap::{
    HeaderOverlap, implementation_headers_overlap, implementation_subjects_overlap, subject_form,
};
use crate::fact::{CancellationToken, CompilationFactKey, FactQueryError};

/// Returns how two implementation headers overlap, or nothing when they don't.
type OverlapCheck = fn(
    &ImplementationHeader,
    &ImplementationHeader,
    &SemanticValueStore,
) -> Result<Option<HeaderOverlap>, SemanticValueStoreError>;

/// Whether two implementations overlap in what they provide.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Overlap {
    Never,
    /// They would, but nothing satisfies a constraint of one of them.
    Conditional,
    Always,
}

impl Compilation {
    pub(in crate::compilation) fn implementation_coherence_diagnostics(
        &self,
        cancellation: &CancellationToken,
    ) -> Result<&DiagnosticBag, FactQueryError> {
        self.implementation_coherence(cancellation).map(DiagnosticResult::diagnostics)
    }

    /// Checks that no two participating implementations overlap. The value has the pairs of this package, or of this
    /// package and the built-in implementations, that overlap apart from a constraint that nothing satisfies.
    pub(in crate::compilation) fn implementation_coherence(
        &self,
        cancellation: &CancellationToken,
    ) -> Result<&DiagnosticResult<Vec<[ImplementationSymbolId; 2]>>, FactQueryError> {
        self.query_with_cancellation(
            CompilationFactKey::ImplementationCoherence,
            &self.state.implementation_coherence,
            cancellation,
            |cancellation| self.compute_implementation_coherence(cancellation),
        )
    }

    fn compute_implementation_coherence(
        &self,
        cancellation: &CancellationToken,
    ) -> Result<DiagnosticResult<Vec<[ImplementationSymbolId; 2]>>, FactQueryError> {
        let participation = self.participating_implementations(cancellation)?;

        let traits = self.implemented_traits(cancellation)?;
        let values = self.semantic_value_store()?;
        let symbols = self.symbol_graph()?;
        let binding_context = self.binding_context(cancellation)?;

        let imported = binding_context.imported_symbols().map_err(binding_query_error)?;

        // The bag keeps its reports longer than the query result.
        let mut diagnostics = traits.diagnostics().clone();

        let families = self.resolve_implementation_families(&binding_context, imported, cancellation)?;

        diagnostics.add_range(families.diagnostics.iter().cloned());

        let participants = participation
            .value()
            .implementations()
            .iter()
            .map(|participant| (participant.implementation(), participant))
            .collect::<BTreeMap<_, _>>();

        let mut requires_family = Vec::new();
        let mut conditional_overlaps = Vec::new();

        let indexes = traits
            .value()
            .compared_traits()
            .map(|definition| Ok((definition, self.implementation_header_index(definition, cancellation)?)))
            .collect::<Result<Vec<_>, FactQueryError>>()?;

        for (definition, index) in &indexes {
            let trait_headers = index.value().headers();

            let forms = trait_headers
                .iter()
                .map(|header| subject_form(header, values))
                .collect::<Vec<_>>();

            let mut by_form = HashMap::new();

            for (index, form) in forms.iter().enumerate() {
                by_form.entry(*form).or_insert_with(Vec::new).push(index);
            }

            // Subjects of different forms never overlap. One that is a type parameter can have any form.
            let of_form = |form: &Option<_>| by_form.get(form).map(Vec::as_slice).unwrap_or_default();

            for (index, left) in trait_headers.iter().enumerate() {
                let mut candidates = match &forms[index] {
                    None => (index + 1..trait_headers.len()).collect::<Vec<_>>(),
                    form => [of_form(form), of_form(&None)].concat(),
                };

                candidates.retain(|candidate| {
                    *candidate > index && traits.value().needs_comparison(*definition, index, *candidate)
                });

                candidates.sort_unstable();

                for right in candidates.into_iter().map(|candidate| &trait_headers[candidate]) {
                    cancellation.check()?;

                    let left_participant = participants.get(&left.implementation()).copied();
                    let right_participant = participants.get(&right.implementation()).copied();

                    let overlap = self.headers_overlap([left, right], implementation_headers_overlap, cancellation)?;

                    if overlap == Overlap::Always {
                        diagnostics.add_range(self.overlap_diagnostics(
                            [(left, left_participant), (right, right_participant)],
                            symbols,
                            cancellation,
                        )?);

                        continue;
                    }

                    let subjects =
                        self.headers_overlap([left, right], implementation_subjects_overlap, cancellation)?;

                    if subjects == Overlap::Always {
                        requires_family.push((left, right));
                    }

                    if [overlap, subjects].contains(&Overlap::Conditional)
                        && !traits.value().is_imported(left.implementation())
                        && !traits.value().is_imported(right.implementation())
                    {
                        conditional_overlaps.push([left.implementation(), right.implementation()]);
                    }
                }
            }
        }

        for (left, right) in requires_family {
            let left_participant = participants.get(&left.implementation()).copied();
            let right_participant = participants.get(&right.implementation()).copied();

            // The two subjects overlap, so both implementations belong to the family of the shared subject and trait.
            // A built-in implementation is always a member, and a declared one is a member once a family lists it.
            let member = |header: &ImplementationHeader, participant: Option<&ParticipatingImplementation>| {
                families.listed.contains(&header.implementation())
                    || participant.is_some_and(|participant| {
                        participant.evidence().kind() == ImplementationParticipationKind::CompilerKnown
                    })
            };

            if member(left, left_participant) && member(right, right_participant) {
                continue;
            }

            let left_context = self.implementation_diagnostic_context(left, cancellation)?;

            let right_context = self.implementation_diagnostic_context(right, cancellation)?;

            let note = DiagnosticNoteKind::GroupImplementationOverloads;

            add_conflict(
                &mut diagnostics,
                symbols,
                DiagnosticKind::CheckingUngroupedImplementationOverloads,
                [
                    (left_participant, &left_context, note),
                    (right_participant, &right_context, note),
                ],
            );
        }

        Ok(DiagnosticResult::new(conditional_overlaps, diagnostics))
    }

    /// Returns whether two implementation headers overlap: they unify, and neither `with(...)` clause is disproven
    /// under the substitution that unifies them.
    fn headers_overlap(
        &self,
        headers: [&ImplementationHeader; 2],
        overlap: OverlapCheck,
        cancellation: &CancellationToken,
    ) -> Result<Overlap, FactQueryError> {
        let values = self.semantic_value_store()?;
        let overlap = |left, right| overlap(left, right, values).map_err(FactQueryError::SemanticValueStore);

        let [left, right] = headers;

        // A type names at most one of the implementations that share a trait but have different names in `@parts(...)`.
        if left.is_for_parts() && right.is_for_parts() {
            let named = |header: &ImplementationHeader| {
                let parts = self.as_parts_implementation(header.implementation(), cancellation)?;

                Ok::<_, FactQueryError>(parts.map(|parts| parts.named(values)))
            };

            let name = named(left)?;

            if name.is_none() || name != named(right)? {
                return Ok(Overlap::Never);
            }
        }

        if overlap(left, right)?.is_none() {
            return Ok(Overlap::Never);
        }

        // Constants such as `3 + 1` and `5` can be equal until they have their values.
        let left = self.evaluated_implementation_header(left, cancellation)?;
        let right = self.evaluated_implementation_header(right, cancellation)?;

        let Some(substitutions) = overlap(&left, &right)? else {
            return Ok(Overlap::Never);
        };

        for (header, substitution) in headers.into_iter().zip(substitutions) {
            // A type that is still open can get the trait from its parts.
            if let Some(subject) = header_type_with_parts(values, header, substitution)?
                && !self.covers_type(header, subject, cancellation)?
            {
                return Ok(Overlap::Never);
            }

            if self.generic_declaration_excluded(header.generic(), substitution, cancellation)? {
                return Ok(Overlap::Conditional);
            }
        }

        Ok(Overlap::Always)
    }

    /// Returns the errors of the first two implementations that give a type the same trait. A use of such a type and trait has them
    /// too, because it has no implementation until the overlap is gone. They equal the errors that the check of the
    /// implementations reports, so each appears once.
    pub(super) fn ambiguous_implementation_diagnostics(
        &self,
        definition: TraitSymbolId,
        candidates: &[ImplementationSelectionCandidate],
        cancellation: &CancellationToken,
    ) -> Result<DiagnosticBag, FactQueryError> {
        let participation = self.participating_implementations(cancellation)?;
        let index = self.implementation_header_index(definition, cancellation)?;
        let values = self.semantic_value_store()?;
        let symbols = self.symbol_graph()?;

        let side = |candidate: &ImplementationSelectionCandidate| {
            let implementation = values.implementation_instance_data(candidate.instance()).definition();

            let header = index
                .value()
                .header(implementation)
                .expect("a selected implementation has a header");

            let participant = participation
                .value()
                .implementations()
                .iter()
                .find(|participant| participant.implementation() == implementation);

            (header, participant)
        };

        let [first, second, ..] = candidates else {
            panic!("an ambiguity has at least two implementations: {candidates:?}");
        };

        self.overlap_diagnostics([side(first), side(second)], symbols, cancellation)
    }

    /// Returns the errors of two implementations that overlap.
    fn overlap_diagnostics(
        &self,
        [(left, left_participant), (right, right_participant)]: [(&ImplementationHeader, Option<&ParticipatingImplementation>);
            2],
        symbols: &SymbolGraph,
        cancellation: &CancellationToken,
    ) -> Result<DiagnosticBag, FactQueryError> {
        let values = self.semantic_value_store()?;

        // Whether a type that `own` implements the trait for also gets it from its parts through `other`.
        let from_parts = |own: &ImplementationHeader, other: &ImplementationHeader| {
            other.is_for_parts() && matches!(values.type_data(own.subject()), TypeData::Named { .. })
        };

        let mut left_context = self.implementation_diagnostic_context(left, cancellation)?;
        let mut right_context = self.implementation_diagnostic_context(right, cancellation)?;

        // The parameter that stands for every type with parts says less than the type they share.
        if from_parts(left, right) {
            right_context = left_context.clone();
        } else if from_parts(right, left) {
            left_context = right_context.clone();
        }

        // A source implementation with the key of a built-in one adds nothing.
        let note = |own: &ImplementationHeader,
                    other: &ImplementationHeader,
                    participant: Option<&ParticipatingImplementation>| {
            if from_parts(own, other) {
                DiagnosticNoteKind::ChooseTraitSource
            } else if participant
                .is_some_and(|other| other.evidence().kind() == ImplementationParticipationKind::CompilerKnown)
            {
                DiagnosticNoteKind::UseBuiltInImplementation
            } else {
                DiagnosticNoteKind::SeparateOverlappingImplementations
            }
        };

        let mut diagnostics = DiagnosticBag::new();

        add_conflict(
            &mut diagnostics,
            symbols,
            DiagnosticKind::CheckingOverlappingImplementation,
            [
                (left_participant, &left_context, note(left, right, right_participant)),
                (right_participant, &right_context, note(right, left, left_participant)),
            ],
        );

        Ok(diagnostics)
    }

    fn implementation_diagnostic_context(
        &self,
        header: &super::index::ImplementationHeader,
        cancellation: &CancellationToken,
    ) -> Result<ImplementationDiagnosticContext, FactQueryError> {
        let checker = self.checker_context(cancellation)?;

        let subject = bray_checker::diagnostic_type(&checker, header.subject()).map_err(FactQueryError::from)?;

        let implemented = bray_checker::diagnostic_applied_trait(&checker, header.trait_application())?;

        Ok(ImplementationDiagnosticContext { subject, implemented })
    }

    fn resolve_implementation_families(
        &self,
        binding_context: &CompilationBindingContext<'_>,
        imported: Option<&ImportedSymbolSkeleton>,
        cancellation: &CancellationToken,
    ) -> Result<ResolvedImplementationFamilies, FactQueryError> {
        let symbols = self.symbol_graph()?;
        let values = self.semantic_value_store()?;

        let mut resolved = ResolvedImplementationFamilies::default();

        // Every declaration with the same subject and trait extends one family, so an arm may appear only once across
        // all of them.
        let mut seen = BTreeMap::<ImplementationSymbolId, Vec<SyntaxAnchor>>::new();

        if let Some(imported) = imported {
            for family in imported.records::<ImplementationOverloadSymbolId>() {
                for arm in family.arms() {
                    if let AnySymbolId::NamedTraitImplementation(implementation) = arm {
                        let implementation = ImplementationSymbolId::from(*implementation);

                        resolved.listed.insert(implementation);
                        seen.entry(implementation).or_default();
                    }
                }
            }
        }

        for family in symbols
            .implementation_overloads()
            .iter()
            .filter(|family| family.origin() == SymbolOrigin::Source)
        {
            cancellation.check()?;

            let family_symbol = family.id().into();

            let family_anchor = family.syntax_anchor().ok_or_else(|| {
                crate::compilation::SemanticQueryFailure::contract(
                    crate::compilation::SemanticQueryContext::Symbol(family_symbol),
                    crate::compilation::SemanticQueryViolation::Missing(
                        crate::compilation::SemanticDataKind::SourceAnchor,
                    ),
                )
            })?;

            let declaration = family_anchor
                .find_descendant::<ImplementationOverloadDeclarationSyntax>(|anchor| self.syntax(anchor))
                .ok_or_else(|| {
                    crate::compilation::SemanticQueryFailure::located_contract(
                        crate::compilation::SemanticQueryContext::Symbol(family_symbol),
                        crate::compilation::SemanticQueryViolation::Missing(
                            crate::compilation::SemanticDataKind::Syntax,
                        ),
                        family_anchor.span(),
                    )
                })?;

            let module = symbols.containing_module(family_symbol).ok_or_else(|| {
                crate::compilation::SemanticQueryFailure::contract(
                    crate::compilation::SemanticQueryContext::Symbol(family_symbol),
                    crate::compilation::SemanticQueryViolation::Missing(
                        crate::compilation::SemanticDataKind::ContainingModule,
                    ),
                )
            })?;

            let expected = bind_family_header(
                binding_context,
                symbols,
                imported,
                module.id(),
                &declaration,
                &mut resolved.diagnostics,
            )?;

            for arm_anchor in family.arm_syntax() {
                let path = arm_anchor
                    .find_descendant::<PathSyntax>(|anchor| self.syntax(anchor))
                    .ok_or_else(|| {
                        crate::compilation::SemanticQueryFailure::located_contract(
                            crate::compilation::SemanticQueryContext::Symbol(family_symbol),
                            crate::compilation::SemanticQueryViolation::Missing(
                                crate::compilation::SemanticDataKind::Syntax,
                            ),
                            arm_anchor.span(),
                        )
                    })?;

                let Some(implementation) = bind_family_arm(
                    binding_context,
                    symbols,
                    imported,
                    module.id(),
                    &path,
                    &mut resolved.diagnostics,
                )?
                else {
                    continue;
                };

                let implementation = ImplementationSymbolId::from(implementation);

                resolved.listed.insert(implementation);

                let identity = symbol_diagnostic_identity(symbols, imported, implementation.into_any())?;

                if let Some(previous) = seen.get_mut(&implementation) {
                    resolved.diagnostics.add(implementation_overload_diagnostic(
                        *arm_anchor,
                        DiagnosticKind::CheckingDuplicateImplementationOverloadArm,
                        DiagnosticImplementationOverloadProblem::DuplicateArm { implementation: identity },
                        previous,
                    ));

                    previous.push(*arm_anchor);

                    continue;
                }

                seen.insert(implementation, vec![*arm_anchor]);

                let Some(expected) = &expected else {
                    continue;
                };

                // An implementation of an unknown trait has no header, and the unknown name has an error of its own.
                let headers = self.implementation_headers_with(implementation, cancellation)?;

                let Some(header) = headers.as_ref().and_then(|headers| headers.value().header(implementation)) else {
                    continue;
                };

                let actual = header.family_key(values);

                let Some(actual) = actual else {
                    resolved.diagnostics.add(implementation_overload_diagnostic(
                        *arm_anchor,
                        DiagnosticKind::CheckingInvalidImplementationOverloadArm,
                        DiagnosticImplementationOverloadProblem::ArmSubjectNotFamilyCompatible {
                            implementation: identity,
                        },
                        &[],
                    ));

                    continue;
                };

                if actual != *expected {
                    resolved.diagnostics.add(implementation_overload_diagnostic(
                        *arm_anchor,
                        DiagnosticKind::CheckingInvalidImplementationOverloadArm,
                        DiagnosticImplementationOverloadProblem::FamilyMismatch {
                            implementation: identity,
                            required: expected.diagnostic(symbols, imported)?,
                            provided: actual.diagnostic(symbols, imported)?,
                        },
                        &[],
                    ));
                }
            }
        }

        Ok(resolved)
    }
}

#[derive(Default)]
struct ResolvedImplementationFamilies {
    /// The implementations that an overload declaration lists.
    listed: BTreeSet<ImplementationSymbolId>,
    diagnostics: DiagnosticBag,
}

#[derive(Clone)]
struct ImplementationDiagnosticContext {
    subject: DiagnosticType,
    implemented: DiagnosticType,
}

fn bind_family_header(
    binding_context: &CompilationBindingContext<'_>,
    symbols: &SymbolGraph,
    imported: Option<&ImportedSymbolSkeleton>,
    module: bray_symbols::ModuleSymbolId,
    declaration: &ImplementationOverloadDeclarationSyntax,
    diagnostics: &mut DiagnosticBag,
) -> Result<Option<ImplementationFamilyKey>, FactQueryError> {
    let subject_syntax = declaration.implementation_overload_subject().type_expression();

    let subject = ImplementationFamilySubject::from_header_syntax(&subject_syntax, &mut |path| {
        bind_surface_path(binding_context, module, path, diagnostics)
    })?;

    let trait_definition = bind_surface_path(binding_context, module, &declaration.trait_path(), diagnostics)?;

    let subject = match subject {
        Ok(subject) => subject,
        Err(FamilyHeaderProblem::SubjectKind(path, symbol)) => {
            diagnostics.add(implementation_overload_diagnostic(
                SyntaxAnchor::from_node(&path),
                DiagnosticKind::CheckingInvalidImplementationOverloadHeader,
                DiagnosticImplementationOverloadProblem::HeaderSubjectKind {
                    subject: symbol_diagnostic_identity(symbols, imported, symbol)?,
                    actual: diagnostic_symbol_kind(symbol.kind()),
                },
                &[],
            ));

            return Ok(None);
        }
        Err(FamilyHeaderProblem::Form) => {
            diagnostics.add(implementation_overload_diagnostic(
                SyntaxAnchor::from_node(&subject_syntax),
                DiagnosticKind::CheckingInvalidImplementationOverloadHeader,
                DiagnosticImplementationOverloadProblem::HeaderSubjectForm,
                &[],
            ));

            return Ok(None);
        }
        Err(FamilyHeaderProblem::Unresolved) => return Ok(None),
    };

    let trait_definition = match trait_definition {
        Some(AnySymbolId::Trait(trait_definition)) => trait_definition,
        Some(symbol) => {
            diagnostics.add(implementation_overload_diagnostic(
                SyntaxAnchor::from_node(&declaration.trait_path()),
                DiagnosticKind::CheckingInvalidImplementationOverloadHeader,
                DiagnosticImplementationOverloadProblem::HeaderTraitKind {
                    trait_definition: symbol_diagnostic_identity(symbols, imported, symbol)?,
                    actual: diagnostic_symbol_kind(symbol.kind()),
                },
                &[],
            ));

            return Ok(None);
        }
        None => return Ok(None),
    };

    Ok(Some(ImplementationFamilyKey::new(subject, trait_definition)))
}

fn bind_family_arm(
    binding_context: &CompilationBindingContext<'_>,
    symbols: &SymbolGraph,
    imported: Option<&ImportedSymbolSkeleton>,
    module: bray_symbols::ModuleSymbolId,
    path: &PathSyntax,
    diagnostics: &mut DiagnosticBag,
) -> Result<Option<NamedTraitImplementationSymbolId>, FactQueryError> {
    let result = bind_surface_path(binding_context, module, path, diagnostics)?;

    let Some(result) = result else {
        return Ok(None);
    };

    let AnySymbolId::NamedTraitImplementation(implementation) = result else {
        diagnostics.add(implementation_overload_diagnostic(
            SyntaxAnchor::from_node(path),
            DiagnosticKind::CheckingInvalidImplementationOverloadArm,
            DiagnosticImplementationOverloadProblem::ArmSymbolKind {
                implementation: symbol_diagnostic_identity(symbols, imported, result)?,
                actual: diagnostic_symbol_kind(result.kind()),
            },
            &[],
        ));

        return Ok(None);
    };

    Ok(Some(implementation))
}

fn implementation_overload_diagnostic(
    anchor: SyntaxAnchor,
    kind: DiagnosticKind,
    problem: DiagnosticImplementationOverloadProblem,
    previous: &[SyntaxAnchor],
) -> Diagnostic {
    let span = anchor.span();

    let label = if kind == DiagnosticKind::CheckingDuplicateImplementationOverloadArm {
        DiagnosticLabelKind::DuplicateOverloadArm
    } else {
        DiagnosticLabelKind::InvalidOverload
    };

    let mut diagnostic = source_diagnostic(anchor, kind)
        .with_label(DiagnosticLabel::primary(label, span))
        .with_arg(DiagnosticArg::implementation_overload_problem(problem));

    if kind == DiagnosticKind::CheckingInvalidImplementationOverloadArm {
        diagnostic = diagnostic.with_note(DiagnosticNote::new(DiagnosticNoteKind::ListMatchingImplementations));
    }

    previous.iter().copied().fold(diagnostic, |diagnostic, previous| {
        diagnostic.with_related_location(DiagnosticRelatedLocation::new(
            DiagnosticRelatedLocationKind::FirstDeclaration,
            previous.span(),
        ))
    })
}

fn bind_surface_path(
    binding_context: &CompilationBindingContext<'_>,
    module: bray_symbols::ModuleSymbolId,
    path: &bray_syntax::PathSyntax,
    diagnostics: &mut DiagnosticBag,
) -> Result<Option<AnySymbolId>, FactQueryError> {
    let result = binding_context
        .bind_surface_path(module, path, NameAccess::Local)
        .map_err(binding_query_error)?;

    diagnostics.add_range(result.diagnostics().iter().cloned());

    match result.value() {
        MemberLookupResult::Found(symbol) => Ok(Some(*symbol)),
        MemberLookupResult::NotFound
        | MemberLookupResult::UndeclaredDependency
        | MemberLookupResult::WrongKind(_)
        | MemberLookupResult::Ambiguous(_)
        | MemberLookupResult::Inaccessible(_)
        | MemberLookupResult::Malformed(_) => Ok(None),
    }
}

/// Returns the struct or union that an implementation for types with parts would be for under a substitution.
fn header_type_with_parts(
    values: &SemanticValueStore,
    header: &ImplementationHeader,
    substitution: GenericSubstitutionId,
) -> Result<Option<TypeId>, FactQueryError> {
    if !header.is_for_parts() {
        return Ok(None);
    }

    let subject = values
        .substitute_type(header.subject(), substitution)
        .map_err(FactQueryError::SemanticValueStore)?;

    Ok(matches!(values.type_data(subject), TypeData::Named { .. }).then_some(subject))
}

/// Whether something has no implementation because several of them overlap. The implementations have the error.
pub(in crate::compilation) fn has_overlap(diagnostics: &DiagnosticBag) -> bool {
    diagnostics
        .by_kind(DiagnosticKind::CheckingOverlappingImplementation)
        .next()
        .is_some()
}

/// Reports a conflict at the place of each implementation: its declaration, or the first `using` that brings it in.
fn add_conflict(
    diagnostics: &mut DiagnosticBag,
    symbols: &SymbolGraph,
    kind: DiagnosticKind,
    sides: [(
        Option<&ParticipatingImplementation>,
        &ImplementationDiagnosticContext,
        DiagnosticNoteKind,
    ); 2],
) {
    let places = sides
        .map(|(participant, ..)| participant.and_then(|participant| participant_source_anchor(participant, symbols)));

    let is_same_using = places[0] == places[1];

    for (index, (_, context, note)) in sides.iter().enumerate() {
        let Some(place) = places[index] else {
            continue;
        };

        let (_, other_context, _) = sides[1 - index];

        let other_place = places[1 - index].filter(|_| !is_same_using);

        diagnostics.add(
            participant_diagnostic(place, kind, context, other_place)
                .with_arg(DiagnosticArg::conflicting_type(other_context.subject.clone()))
                .with_note(DiagnosticNote::new(*note)),
        );

        // One `using` can bring in both, which is one problem.
        if is_same_using {
            break;
        }
    }
}

fn participant_diagnostic(
    anchor: SyntaxAnchor,
    kind: DiagnosticKind,
    context: &ImplementationDiagnosticContext,
    related: Option<SyntaxAnchor>,
) -> Diagnostic {
    let label = match kind {
        DiagnosticKind::CheckingOverlappingImplementation => DiagnosticLabelKind::OverlappingImplementation,
        DiagnosticKind::CheckingUngroupedImplementationOverloads => {
            DiagnosticLabelKind::UngroupedImplementationOverload
        }
        _ => unreachable!("participant diagnostics must describe implementation conflicts"),
    };

    let span = anchor.span();

    let diagnostic = source_diagnostic(anchor, kind)
        .with_label(DiagnosticLabel::primary(label, span))
        .with_arg(DiagnosticArg::actual_type(context.subject.clone()))
        .with_arg(DiagnosticArg::expected_type(context.implemented.clone()));

    let Some(related) = related else {
        return diagnostic;
    };

    diagnostic.with_related_location(DiagnosticRelatedLocation::new(
        DiagnosticRelatedLocationKind::ConflictingDeclaration,
        related.span(),
    ))
}

#[cfg(test)]
mod tests {
    use bray_diagnostics::{DiagnosticBag, DiagnosticKind};

    use crate::Compilation;
    use crate::fact::CompilationFactKey;
    use crate::test_support::{compilation, diagnostic_kinds};

    const OVERLOAD_SURFACE: &str = r#"
    module app;

    trait Reader<Mode>
    {
    }

    struct Buffer<T>
    {
    }

    struct Pair<First, Second>
    {
    }

    struct Bytes
    {
    }

    struct Lines
    {
    }
    "#;

    /// Two implementations of `Reader<Bytes>` for the same exact `Buffer<Bytes>` type.
    const EXACT_DUPLICATE_IMPLEMENTATIONS: &str = r#"
    impl FirstReader = Buffer<Bytes>(Reader<Bytes>)
    {
    }

    impl SecondReader = Buffer<Bytes>(Reader<Bytes>)
    {
    }
    "#;

    #[test]
    fn disjoint_implementation_overload_arms_form_one_valid_family() {
        let compilation = compilation(&format!(
            "{OVERLOAD_SURFACE}{}",
            r#"
                impl BytesReader = Buffer<T>(Reader<Bytes>)
                {
                }

                impl LinesReader = Buffer<T>(Reader<Lines>)
                {
                }

                overload Buffer(Reader) =
                {
                    BytesReader,
                    LinesReader,
                }
            "#
        ));

        let diagnostics = coherence_diagnostics(&compilation);

        assert!(diagnostics.is_empty(), "{diagnostics:?}");

        assert!(
            compilation
                .state
                .fact_runtime
                .dependencies(&CompilationFactKey::ImplementationCoherence)
                .is_ok_and(|dependencies| dependencies.is_some())
        );
    }

    #[test]
    fn exact_and_generic_implementation_overlap_is_reported_at_each_declaration() {
        let exact = compilation(&format!("{OVERLOAD_SURFACE}{}", EXACT_DUPLICATE_IMPLEMENTATIONS));

        assert_eq!(
            diagnostic_kinds(exact.semantic_diagnostics())
                .into_iter()
                .filter(|kind| *kind == DiagnosticKind::CheckingOverlappingImplementation)
                .count(),
            2
        );

        bray_testing::assert_goal_state_diagnostic_kind(
            exact.semantic_diagnostics(),
            DiagnosticKind::CheckingOverlappingImplementation,
        );

        for diagnostic in exact
            .semantic_diagnostics()
            .iter()
            .filter(|diagnostic| diagnostic.kind() == DiagnosticKind::CheckingOverlappingImplementation)
        {
            bray_testing::assert_goal_state_diagnostic(diagnostic);
        }

        let generic = compilation(&format!(
            "{OVERLOAD_SURFACE}{}",
            r#"
                impl FirstReader = Buffer<T>(Reader<T>)
                {
                }

                impl SecondReader = Buffer<U>(Reader<U>)
                {
                }
            "#
        ));

        assert_eq!(
            diagnostic_kinds(generic.semantic_diagnostics())
                .into_iter()
                .filter(|kind| *kind == DiagnosticKind::CheckingOverlappingImplementation)
                .count(),
            2
        );

        for diagnostic in generic
            .semantic_diagnostics()
            .iter()
            .filter(|diagnostic| diagnostic.kind() == DiagnosticKind::CheckingOverlappingImplementation)
        {
            bray_testing::assert_goal_state_diagnostic(diagnostic);
        }
    }

    #[test]
    fn overlaps_are_found_among_many_implementations_of_a_trait() {
        let implementations = |last: &str| {
            let types = (0..600)
                .map(|index| {
                    format!("struct Item{index} {{ value: i32; }}\nimpl Reader{index} = Item{index}(Marked) {{}}\n")
                })
                .collect::<String>();

            compilation(&format!("module app;\ntrait Marked {{}}\n{types}{last}"))
        };

        let separate = implementations("");

        assert!(coherence_diagnostics(&separate).is_empty());

        let repeated = implementations("impl Again = Item7(Marked) {}");

        assert_eq!(
            diagnostic_kinds(coherence_diagnostics(&repeated)),
            [DiagnosticKind::CheckingOverlappingImplementation; 2]
        );
    }

    #[test]
    fn constraints_and_repeated_parameters_can_prove_implementations_disjoint() {
        let compilation = compilation(&format!(
            "{OVERLOAD_SURFACE}{}",
            r#"
                impl Repeated = Pair<T, T>(Reader<Bytes>)
                {
                }

                impl Different = Pair<Bytes, Lines>(Reader<Bytes>)
                {
                }

                impl Impossible = Buffer<T>(Reader<Bytes>)
                    with(false)
                {
                }

                impl Concrete = Buffer<Bytes>(Reader<Bytes>)
                {
                }
            "#
        ));

        let diagnostic_kinds = diagnostic_kinds(compilation.semantic_diagnostics());

        assert!(!diagnostic_kinds.contains(&DiagnosticKind::CheckingOverlappingImplementation));

        assert!(!diagnostic_kinds.contains(&DiagnosticKind::CheckingUngroupedImplementationOverloads));
    }

    #[test]
    fn a_type_can_state_a_constraint_that_no_implementation_satisfies_yet() {
        let compilation = compilation(
            "module app;
            trait Marked {}
            trait Shown {}
            struct Holder<S> with(S: Marked) { value: S; }
            struct Buffer<T> { value: T; }
            impl HolderShown = Holder<Buffer<T>>(Shown) with(Buffer<T>: Marked) {}",
        );

        assert!(diagnostic_kinds(compilation.semantic_diagnostics()).is_empty());
    }

    #[test]
    fn a_constrained_implementation_overlaps_only_where_its_constraints_hold() {
        // `Buffer<T>` can be `Buffer<Bytes>` only, because only `Bytes` is `Marked`.
        let surface = format!(
            "{OVERLOAD_SURFACE}{}",
            r#"
                trait Marked
                {
                }

                impl BytesMarked = Bytes(Marked)
                {
                }

                impl MarkedReader = Buffer<T>(Reader<Lines>)
                    with(T: Marked)
                {
                }
            "#
        );

        for (implementation, overlaps) in [
            ("impl BytesReader = Buffer<Bytes>(Reader<Lines>) {}", true),
            ("impl LinesReader = Buffer<Lines>(Reader<Lines>) {}", false),
        ] {
            let compilation = compilation(&format!("{surface}{implementation}"));

            assert_eq!(
                diagnostic_kinds(compilation.semantic_diagnostics())
                    .contains(&DiagnosticKind::CheckingOverlappingImplementation),
                overlaps,
                "{implementation}"
            );
        }

        // `Buffer<T>` for any `T` stays disjoint from the rule for a marked type while no `Buffer` is `Marked`.
        let rule = r#"
            trait Shown {}
            impl MarkedShown = T(Shown) with(T: Marked) {}
            impl BufferShown = Buffer<T>(Shown) {}
        "#;

        for (implementation, overlaps) in [
            ("", false),
            ("impl PairMarked = Pair<T, Bytes>(Marked) {}", false),
            ("impl BufferMarked = Buffer<Bytes>(Marked) {}", true),
            ("trait Other {} impl EveryMarked = T(Marked) with(T: Other) {}", true),
            ("impl BorrowMarked = &T(Marked) {}", false),
        ] {
            let compilation = compilation(&format!("{surface}{rule}{implementation}"));

            assert_eq!(
                diagnostic_kinds(compilation.semantic_diagnostics())
                    .contains(&DiagnosticKind::CheckingOverlappingImplementation),
                overlaps,
                "{implementation}"
            );
        }

        // The arguments of the trait count too, and so does the form of a type without a name.
        for (constraint, head, implementation, overlaps) in [
            ("&T: Marked", "&[U; 2]", "", false),
            ("&T: Marked", "&[U; 2]", "impl ArrayMarked = &[u8; N](Marked) {}", true),
            ("&T: Marked", "&[U; 2]", "impl ArrayMarked = &[u8; 3](Marked) {}", false),
            (
                "T: Reader<T>",
                "Pair<U, U>",
                "impl PairReader = Pair<U, U>(Reader<U>) {}",
                false,
            ),
            (
                "T: Reader<T>",
                "Pair<U, U>",
                "impl PairReader = Pair<U, V>(Reader<Pair<V, U>>) {}",
                true,
            ),
            // Each package can implement the trait for types of its own.
            ("T: Marked", "U", "", true),
            // A copy contract needs no implementation, so the form of the type decides whether it can have one.
            ("T: Copyable", "Pair<U, U>", "", false),
            ("T: Copyable", "Pair<U, U>?", "", false),
            ("T: Copyable", "&mut U", "", false),
            ("T: Copyable", "&U", "", true),
            ("T: Copyable", "U?", "", true),
            (
                "T: Copyable",
                "Twin<U>",
                "@parts(Copyable) struct Twin<T> { left: T; right: T; }",
                true,
            ),
        ] {
            let subject = constraint.split(':').next().unwrap_or_default();

            let compilation = compilation(&format!(
                "{surface} trait Shown {{}}
                impl ConstrainedShown = {subject}(Shown) with({constraint}) {{}}
                impl HeadShown = {head}(Shown) {{}}
                {implementation}"
            ));

            assert_eq!(
                diagnostic_kinds(compilation.semantic_diagnostics())
                    .contains(&DiagnosticKind::CheckingOverlappingImplementation),
                overlaps,
                "{constraint} {head} {implementation}"
            );
        }

        // Another application of the trait for a subject that the constraint rules out needs no overload family.
        let compilation = compilation(&format!(
            "{surface}{}",
            "impl LinesBytesReader = Buffer<Lines>(Reader<Bytes>) {}"
        ));

        assert!(diagnostic_kinds(compilation.semantic_diagnostics()).is_empty());
    }

    #[test]
    fn a_source_implementation_cannot_take_the_key_of_a_built_in_integer_conversion() {
        let conversion = |subject: &str, target: &str| {
            format!(
                r#"
                module app;

                struct Port
                {{
                    value: u16;
                }}

                impl Conversion = {subject}(CheckedConvertTo<{target}>)
                {{
                    type Error = ConversionError;

                    consume func convert_checked() -> Result<{target}, ConversionError>
                    {{
                        return Error(ConversionError.OutOfRange);
                    }}
                }}
                "#
            )
        };

        let duplicate = compilation(&conversion("i32", "u8"));

        assert!(
            diagnostic_kinds(coherence_diagnostics(&duplicate))
                .contains(&DiagnosticKind::CheckingOverlappingImplementation)
        );

        // A source type isn't an integer type, so its conversion is disjoint from the built-in ones.
        let distinct = compilation(&conversion("Port", "u8"));

        assert!(diagnostic_kinds(coherence_diagnostics(&distinct)).is_empty());
    }

    #[test]
    fn a_source_implementation_cannot_take_the_key_of_a_built_in_scalar_implementation() {
        let implementation = |subject: &str, header: &str, member: &str| {
            format!(
                r#"
                module app;

                struct Meters
                {{
                    value: u32;
                }}

                impl Source = {subject}({header})
                {{
                    {member}
                }}
                "#
            )
        };

        let addition = |subject: &str| {
            implementation(
                subject,
                &format!("Add<{subject}>"),
                &format!("type Output = {subject}; func add(pos rhs: &{subject}) -> {subject} {{ return *rhs; }}"),
            )
        };

        let equality = |subject: &str| {
            implementation(
                subject,
                &format!("Equatable<{subject}>"),
                &format!("func equals(pos rhs: &{subject}) -> bool {{ return true; }}"),
            )
        };

        // The built-in implementation already exists, so the diagnostic says to use it.
        for source in [
            addition("u32"),
            addition("r64"),
            addition("c64"),
            equality("bool"),
            equality("string"),
            equality("(u32, bool)"),
        ] {
            let duplicate = compilation(&source);

            let overlap = coherence_diagnostics(&duplicate)
                .iter()
                .find(|diagnostic| diagnostic.kind() == DiagnosticKind::CheckingOverlappingImplementation)
                .unwrap_or_else(|| panic!("the duplicate key is an overlap: {source}"));

            assert_eq!(
                overlap
                    .notes()
                    .iter()
                    .map(bray_diagnostics::DiagnosticNote::kind)
                    .collect::<Vec<_>>(),
                vec![bray_diagnostics::DiagnosticNoteKind::UseBuiltInImplementation]
            );
        }

        for source in [addition("Meters"), equality("Meters")] {
            assert!(
                diagnostic_kinds(coherence_diagnostics(&compilation(&source))).is_empty(),
                "{source}"
            );
        }
    }

    #[test]
    fn disjoint_subject_patterns_do_not_require_an_overload_family() {
        let compilation = compilation(&format!(
            "{OVERLOAD_SURFACE}{}",
            r#"
                impl BytesReader = Buffer<Bytes>(Reader<Bytes>)
                {
                }

                impl LinesReader = Buffer<Lines>(Reader<Lines>)
                {
                }
            "#
        ));

        let diagnostic_kinds = diagnostic_kinds(compilation.semantic_diagnostics());

        assert!(!diagnostic_kinds.contains(&DiagnosticKind::CheckingUngroupedImplementationOverloads));
    }

    #[test]
    fn disjoint_trait_applications_require_one_explicit_overload_family() {
        let compilation = compilation(&format!(
            "{OVERLOAD_SURFACE}{}",
            r#"
                impl BytesReader = Buffer<T>(Reader<Bytes>)
                {
                }

                impl LinesReader = Buffer<T>(Reader<Lines>)
                {
                }
            "#
        ));

        assert_eq!(
            diagnostic_kinds(compilation.semantic_diagnostics())
                .into_iter()
                .filter(|kind| { *kind == DiagnosticKind::CheckingUngroupedImplementationOverloads })
                .count(),
            2
        );

        bray_testing::assert_goal_state_diagnostic_kind(
            compilation.semantic_diagnostics(),
            DiagnosticKind::CheckingUngroupedImplementationOverloads,
        );
    }

    #[test]
    fn implementation_overload_header_requires_a_structural_subject() {
        let compilation = compilation(&format!(
            "{OVERLOAD_SURFACE}{}",
            r#"
overload Reader(Buffer) =
{
}
"#
        ));

        let diagnostics = coherence_diagnostics(&compilation);

        assert_eq!(
            diagnostic_kinds(diagnostics),
            [DiagnosticKind::CheckingInvalidImplementationOverloadHeader]
        );

        bray_testing::assert_goal_state_diagnostic_kind(
            diagnostics,
            DiagnosticKind::CheckingInvalidImplementationOverloadHeader,
        );
    }

    #[test]
    fn implementation_overload_arm_reports_the_exact_family_mismatch() {
        let compilation = compilation(&format!(
            "{OVERLOAD_SURFACE}{}",
            r#"
                trait Writer<Mode>
                {
                }

                impl BytesWriter = Buffer<T>(Writer<Bytes>)
                {
                }

                overload Buffer(Reader) =
                {
                    BytesWriter,
                }
            "#
        ));

        let diagnostics = coherence_diagnostics(&compilation);

        assert_eq!(
            diagnostic_kinds(diagnostics),
            [DiagnosticKind::CheckingInvalidImplementationOverloadArm]
        );

        bray_testing::assert_goal_state_diagnostic_kind(
            diagnostics,
            DiagnosticKind::CheckingInvalidImplementationOverloadArm,
        );
    }

    #[test]
    fn type_form_implementation_overload_families_group_type_form_arms() {
        let grouped = compilation(&format!(
            "{OVERLOAD_SURFACE}{}",
            r#"
                impl BytesReader = &Buffer<T>?(Reader<Bytes>)
                {
                }

                impl LinesReader = &Buffer<T>?(Reader<Lines>)
                {
                }

                impl PairBytesReader = (Buffer<T>, [Bytes])(Reader<Bytes>)
                {
                }

                impl PairLinesReader = (Buffer<T>, [Bytes])(Reader<Lines>)
                {
                }

                overload (&Buffer?)(Reader) =
                {
                    BytesReader,
                    LinesReader,
                }

                overload ((Buffer, [Bytes]))(Reader) =
                {
                    PairBytesReader,
                    PairLinesReader,
                }
            "#
        ));

        let diagnostics = coherence_diagnostics(&grouped);

        assert!(diagnostics.is_empty(), "{diagnostics:?}");

        let ungrouped = compilation(&format!(
            "{OVERLOAD_SURFACE}{}",
            r#"
                impl BytesReader = &Buffer<T>?(Reader<Bytes>)
                {
                }

                impl LinesReader = &Buffer<T>?(Reader<Lines>)
                {
                }
            "#
        ));

        assert_eq!(
            diagnostic_kinds(coherence_diagnostics(&ungrouped)),
            [
                DiagnosticKind::CheckingUngroupedImplementationOverloads,
                DiagnosticKind::CheckingUngroupedImplementationOverloads,
            ]
        );
    }

    #[test]
    fn implementation_overload_header_rejects_subjects_without_a_family_form() {
        let compilation = compilation(&format!(
            "{OVERLOAD_SURFACE}{}",
            r#"
overload (Buffer<Bytes>?)(Reader) =
{
}
"#
        ));

        let diagnostics = coherence_diagnostics(&compilation);

        assert_eq!(
            diagnostic_kinds(diagnostics),
            [DiagnosticKind::CheckingInvalidImplementationOverloadHeader]
        );

        bray_testing::assert_goal_state_diagnostic_kind(
            diagnostics,
            DiagnosticKind::CheckingInvalidImplementationOverloadHeader,
        );
    }

    #[test]
    fn implementation_overload_arm_reports_a_type_form_family_mismatch() {
        let compilation = compilation(&format!(
            "{OVERLOAD_SURFACE}{}",
            r#"
                impl BytesReader = Buffer<T>(Reader<Bytes>)
                {
                }

                overload (Buffer?)(Reader) =
                {
                    BytesReader,
                }
            "#
        ));

        let diagnostics = coherence_diagnostics(&compilation);

        assert_eq!(
            diagnostic_kinds(diagnostics),
            [DiagnosticKind::CheckingInvalidImplementationOverloadArm]
        );
    }

    #[test]
    fn implementation_overload_repeated_arm_retains_every_prior_origin() {
        let compilation = compilation(&format!(
            "{OVERLOAD_SURFACE}{}",
            r#"
                impl BytesReader = Buffer<T>(Reader<Bytes>)
                {
                }

                overload Buffer(Reader) =
                {
                    BytesReader,
                    BytesReader,
                    BytesReader,
                }
            "#
        ));

        let diagnostics = coherence_diagnostics(&compilation);

        let duplicates = diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.kind() == DiagnosticKind::CheckingDuplicateImplementationOverloadArm)
            .collect::<Vec<_>>();

        assert_eq!(duplicates.len(), 2);
        assert_eq!(duplicates[0].related_locations().len(), 1);
        assert_eq!(duplicates[1].related_locations().len(), 2);

        bray_testing::assert_goal_state_diagnostic_kind(
            diagnostics,
            DiagnosticKind::CheckingDuplicateImplementationOverloadArm,
        );
    }

    #[test]
    fn overload_declarations_with_one_subject_and_trait_extend_one_family() {
        let implementations = r#"
            impl BytesReader = Buffer<T>(Reader<Bytes>)
            {
            }

            impl LinesReader = Buffer<T>(Reader<Lines>)
            {
            }

            overload Buffer(Reader) =
            {
                BytesReader,
            }
        "#;

        let extended = compilation(&format!(
            "{OVERLOAD_SURFACE}{implementations}{}",
            "overload Buffer(Reader) = { LinesReader, }"
        ));

        assert!(diagnostic_kinds(coherence_diagnostics(&extended)).is_empty());

        // An arm that the family already lists isn't added again.
        let repeated = compilation(&format!(
            "{OVERLOAD_SURFACE}{implementations}{}",
            "overload Buffer(Reader) = { LinesReader, BytesReader, }"
        ));

        assert_eq!(
            diagnostic_kinds(coherence_diagnostics(&repeated)),
            [DiagnosticKind::CheckingDuplicateImplementationOverloadArm]
        );
    }

    #[test]
    fn a_built_in_implementation_belongs_to_the_family_of_its_subject_and_trait() {
        let conversion = |family: &str| {
            format!(
                r#"
                module app;

                struct Port
                {{
                    value: u16;
                }}

                impl PortConversion = u16(CheckedConvertTo<Port>)
                {{
                    type Error = ConversionError;

                    consume func convert_checked() -> Result<Port, ConversionError>
                    {{
                        return Error(ConversionError.OutOfRange);
                    }}
                }}
                {family}
                "#
            )
        };

        let ungrouped = compilation(&conversion(""));

        assert!(
            diagnostic_kinds(coherence_diagnostics(&ungrouped))
                .contains(&DiagnosticKind::CheckingUngroupedImplementationOverloads)
        );

        let grouped = compilation(&conversion("overload u16(CheckedConvertTo) = { PortConversion, }"));

        assert!(diagnostic_kinds(coherence_diagnostics(&grouped)).is_empty());
    }

    #[test]
    fn implementation_overload_arm_requires_a_named_trait_implementation() {
        let compilation = compilation(&format!(
            "{OVERLOAD_SURFACE}{}",
            r#"
overload Buffer(Reader) =
{
    Bytes,
}
"#
        ));

        let diagnostics = coherence_diagnostics(&compilation);

        assert_eq!(
            diagnostic_kinds(diagnostics),
            [DiagnosticKind::CheckingInvalidImplementationOverloadArm]
        );

        bray_testing::assert_goal_state_diagnostic_kind(
            diagnostics,
            DiagnosticKind::CheckingInvalidImplementationOverloadArm,
        );
    }

    /// Returns the implementation coherence diagnostics of a completed validation.
    fn coherence_diagnostics(compilation: &Compilation) -> &DiagnosticBag {
        compilation
            .implementation_coherence_diagnostics(&compilation.state.cancellation)
            .unwrap_or_else(|error| panic!("coherence validation must complete: {error:?}"))
    }
}
