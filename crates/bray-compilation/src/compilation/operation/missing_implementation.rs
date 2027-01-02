use std::collections::BTreeSet;

use bray_binder::BindingQueryContext;
use bray_bound_tree::{
    BoundExpression, BoundExpressionId, BoundMemberSelector, BoundUnit, BoundUnitKey, CheckedSemanticSelections,
    SelectedOperation, SemanticSelection,
};
use bray_checker::TypeNormalizer;
use bray_compiler_known::{CompilerKnownOperationRole, RepresentationRole};
use bray_diagnostics::{
    Diagnostic, DiagnosticArg, DiagnosticBag, DiagnosticKind, DiagnosticLabel, DiagnosticLabelKind, DiagnosticName,
    DiagnosticNote, DiagnosticNoteKind, DiagnosticRelatedLocation, DiagnosticRelatedLocationKind, DiagnosticSnippet,
    SeverityKind,
};
use bray_symbols::{
    AnySymbolId, CallImplementation, CheckedConstraintKind, GenericBinding, GenericParameterSymbolId,
    GenericSubstitutionId, ImplementationCandidate, ImplementationRequirementKey, ImplementationSymbolId,
    SemanticValueStore, SymbolName, TraitApplicationId, TraitSymbolId, TypeData, TypeId,
};

use super::constraint::{constraint_evidence, unit_generic_constraints};
use super::model::{OperationSite, SemanticResolution};
use super::query::member_selection_diagnostic;
use super::trait_view::{expression_span, is_unresolved};
use crate::compilation::Compilation;
use crate::compilation::binder::{CompilationBindingContext, binding_query_error};
use crate::compilation::foreign::compiler_known_representation;
use crate::compilation::generic_constraint::ConstraintEvidence;
use crate::compilation::implementation::{NeededTrait, UnimportedImplementation, implementation_requirement};
use crate::compilation::trait_refinement::applied_refined_trait_application;
use crate::fact::{CancellationToken, FactQueryError};

impl Compilation {
    /// Says why none of the types a value can be used as implements a trait. When a dependency has an implementation, the
    /// error names it. Otherwise the error is about the first type.
    pub(in crate::compilation) fn missing_implementation_diagnostic(
        &self,
        site: &OperationSite<'_, '_>,
        subjects: &[TypeId],
        application: TraitApplicationId,
    ) -> Result<Diagnostic, FactQueryError> {
        let context = site.binding_context;

        // Nothing implements a refinement, only the trait that it refines.
        let implemented = applied_refined_trait_application(context, application)
            .map_err(binding_query_error)?
            .unwrap_or(application);

        let needed = NeededTrait::Application(implemented);

        if let Some(unimported) = self.unimported_implementation_diagnostic(site, subjects, needed)? {
            return Ok(unimported);
        }

        let subject = *subjects.first().expect("a use of a trait has a type");

        let diagnostic = self.unusable_view_diagnostic(
            site,
            subject,
            application,
            DiagnosticKind::CheckingMissingViewImplementation,
        )?;

        let definition = context.semantic_values().trait_application_data(implemented).definition();

        let help = if self.needs_type_name(context, subject, [definition])? {
            DiagnosticNoteKind::UseStructForTuple
        } else {
            DiagnosticNoteKind::ImplementTraitOfView
        };

        Ok(diagnostic.with_note(DiagnosticNote::new(help)))
    }

    /// Says that an iteration can't go through its source, of type `source_type`, because the type that it asks for a
    /// cursor doesn't implement `Iterable`. `help` is the note for a source without a more specific one.
    pub(in crate::compilation) fn uniterable_source_diagnostic(
        &self,
        site: &OperationSite<'_, '_>,
        (subject, application): (TypeId, TraitApplicationId),
        source_type: TypeId,
        help: DiagnosticNoteKind,
    ) -> Result<Diagnostic, FactQueryError> {
        let values = site.binding_context.semantic_values();

        let is_borrow_of =
            |ty, source| matches!(*values.type_data(ty), TypeData::Borrow { target, .. } if target == source);

        let is_text = matches!(
            *values.type_data(source_type),
            TypeData::Named { definition, .. }
                if compiler_known_representation(self, definition) == Some(RepresentationRole::String)
        );

        // The loop borrows the borrow, and only a borrow of the value behind it could be `Iterable`.
        let (reported, help) =
            if is_borrow_of(subject, source_type) && matches!(values.type_data(source_type), TypeData::Borrow { .. }) {
                (source_type, DiagnosticNoteKind::IterateOverBorrowedValue)
            } else if is_text {
                (source_type, DiagnosticNoteKind::IterateOverCharacters)
            } else {
                let iterator = self.iteration_protocol()?.iterator_trait();
                let iterator = implementation_requirement(values, subject, iterator, [], [])?.trait_application();

                // An iterator is its own cursor, so an implementation of either trait lets the loop go through it.
                for application in [application, iterator] {
                    let needed = NeededTrait::Application(application);

                    if let Some(unimported) = self.unimported_implementation_diagnostic(site, &[subject], needed)? {
                        return Ok(unimported);
                    }
                }

                (subject, help)
            };

        let checker = self.checker_context(site.binding_context.cancellation())?;

        Ok(
            missing_implementation(site.unit, site.expression, DiagnosticKind::CheckingUniterableSource)
                .with_arg(DiagnosticArg::actual_type(bray_checker::diagnostic_type(&checker, reported)?))
                .with_note(DiagnosticNote::new(help)),
        )
    }

    /// Names an implementation of a dependency that would give an operation to its first operand, when there is one. The
    /// trait of the operation has one of the argument lists.
    pub(super) fn unimported_operation_diagnostic<'types>(
        &self,
        site: &OperationSite<'_, '_>,
        role: CompilerKnownOperationRole,
        subject: TypeId,
        arguments: impl IntoIterator<Item = &'types [TypeId]>,
    ) -> Result<Option<Diagnostic>, FactQueryError> {
        if is_unresolved(site.binding_context.semantic_values(), subject) {
            return Ok(None);
        }

        for arguments in arguments {
            let (_, requirement) =
                self.operation_requirement(site.binding_context, site.unit.key(), role, subject, arguments)?;

            let needed = NeededTrait::Application(requirement.trait_application());

            if let Some(diagnostic) = self.unimported_implementation_diagnostic(site, &[subject], needed)? {
                return Ok(Some(diagnostic));
            }
        }

        Ok(None)
    }

    /// Says that a type implements the trait that `refinement` refines, but doesn't promise what the refinement states.
    pub(super) fn unmet_refinement_diagnostic(
        &self,
        site: &OperationSite<'_, '_>,
        subject: TypeId,
        refinement: TraitApplicationId,
    ) -> Result<Diagnostic, FactQueryError> {
        let diagnostic =
            self.unusable_view_diagnostic(site, subject, refinement, DiagnosticKind::CheckingUnmetViewRefinement)?;

        Ok(diagnostic.with_note(DiagnosticNote::new(DiagnosticNoteKind::MeetTraitRefinement)))
    }

    /// Returns an error of `kind` that names a type and the trait view that its values can't be used as.
    fn unusable_view_diagnostic(
        &self,
        site: &OperationSite<'_, '_>,
        subject: TypeId,
        application: TraitApplicationId,
        kind: DiagnosticKind,
    ) -> Result<Diagnostic, FactQueryError> {
        let context = site.binding_context;
        let checker = self.checker_context(context.cancellation())?;
        let described = |ty| bray_checker::diagnostic_type(&checker, ty).map_err(FactQueryError::from);

        let view = context
            .semantic_values()
            .intern_type(TypeData::TraitView(application))
            .map_err(FactQueryError::SemanticValueStore)?;

        Ok(missing_implementation(site.unit, site.expression, kind)
            .with_arg(DiagnosticArg::expected_type(described(view)?))
            .with_arg(DiagnosticArg::actual_type(described(subject)?)))
    }

    /// Says that nothing has a member of this name. `receiver` is the value that the program took the member from, with
    /// its type and the types that the access reaches through it.
    pub(super) fn missing_member_diagnostic(
        &self,
        site: &OperationSite<'_, '_>,
        name: &SymbolName,
        receiver: Option<(BoundExpressionId, &[TypeId])>,
    ) -> Result<Diagnostic, FactQueryError> {
        let missing =
            member_selection_diagnostic(site.unit, site.expression, name, DiagnosticKind::BindingUnresolvedName);

        let Some((receiver, subjects)) = receiver else {
            return Ok(missing);
        };

        let innermost = *subjects.last().expect("an access has a subject");

        let span = expression_span(site.unit, receiver);
        let source = self.source(span.source_id()).expect("an expression belongs to a source");

        let receiver = DiagnosticArg::token_text(DiagnosticSnippet::from_source(source, span.resolve(source).range()));

        if let TypeData::Nullable(_) = site.binding_context.semantic_values().type_data(innermost) {
            return Ok(missing.with_note(DiagnosticNote::new(DiagnosticNoteKind::TakePresentValue).with_arg(receiver)));
        }

        let members = self.participating_trait_members(site.binding_context, name)?;
        let definitions = members.into_iter().map(|(_, definition)| definition).collect::<Vec<_>>();
        let lacks_name = self.needs_type_name(site.binding_context, innermost, definitions.iter().copied())?;

        let role = match site.binding_context.semantic_values().type_data(innermost) {
            TypeData::Named { definition, .. } => compiler_known_representation(self, *definition),
            _ => None,
        };

        let checker = self.checker_context(site.binding_context.cancellation())?;
        let ty = bray_checker::diagnostic_type(&checker, subjects[0]).map_err(FactQueryError::from)?;

        let explained = missing.with_note(
            DiagnosticNote::new(DiagnosticNoteKind::TypeWithoutMember)
                .with_arg(receiver)
                .with_arg(DiagnosticArg::actual_type(ty)),
        );

        if let TypeData::TypeParameter(_) = site.binding_context.semantic_values().type_data(innermost) {
            let parameter = bray_checker::diagnostic_type(&checker, innermost).map_err(FactQueryError::from)?;

            let note = match definitions.first() {
                Some(definition) => {
                    let path = bray_checker::declaration_path(&checker, (*definition).into())?;

                    DiagnosticNote::new(DiagnosticNoteKind::AskForTraitWithMember)
                        .with_arg(DiagnosticArg::declaration_name(DiagnosticName::qualified(&path)))
                }
                None => DiagnosticNote::new(DiagnosticNoteKind::TypeParameterWithoutMember),
            };

            return Ok(explained.with_note(note.with_arg(DiagnosticArg::actual_type(parameter))));
        }

        Ok(match role {
            Some(RepresentationRole::Result) => {
                explained.with_note(DiagnosticNote::new(DiagnosticNoteKind::HandleResult))
            }
            Some(RepresentationRole::Future) => {
                explained.with_note(DiagnosticNote::new(DiagnosticNoteKind::AwaitFuture))
            }
            // Only the template literal around a number has this method.
            Some(role) if role.is_formatted_scalar() && name.as_str() == "to_string" => {
                explained.with_note(DiagnosticNote::new(DiagnosticNoteKind::FormatValue))
            }
            _ if lacks_name => explained.with_note(DiagnosticNote::new(DiagnosticNoteKind::UseStructForTuple)),
            _ => explained,
        })
    }

    /// Whether a type is a tuple, and one of the implementations of some traits would be for it if it had a name. Such an
    /// implementation constructs a value from its parts.
    fn needs_type_name(
        &self,
        context: &CompilationBindingContext<'_>,
        ty: TypeId,
        traits: impl IntoIterator<Item = TraitSymbolId>,
    ) -> Result<bool, FactQueryError> {
        let TypeData::Tuple(_) = context.semantic_values().type_data(ty) else {
            return Ok(false);
        };

        let implemented = self.implemented_traits(context.cancellation())?.value();

        Ok(traits
            .into_iter()
            .filter_map(|definition| implemented.for_parts(definition))
            .any(|implementation| implemented.constructs_from_parts(implementation)))
    }

    /// Names an implementation of a dependency that would give a value a member of this name, when there is one.
    pub(super) fn unimported_member_diagnostic(
        &self,
        site: &OperationSite<'_, '_>,
        subjects: &[TypeId],
        name: &SymbolName,
    ) -> Result<Option<Diagnostic>, FactQueryError> {
        self.unimported_implementation_diagnostic(site, subjects, NeededTrait::WithMember(name))
    }

    /// Says that a value lacks a trait with a member of this name, when an implementation for its type exists but its
    /// `with(...)` clause doesn't hold. A method call doesn't mean the trait of an operator, whose methods have common names
    /// such as `add`.
    pub(super) fn unfulfilled_member_diagnostic(
        &self,
        site: &OperationSite<'_, '_>,
        subject: TypeId,
        name: &SymbolName,
    ) -> Result<Option<Diagnostic>, FactQueryError> {
        let context = site.binding_context;
        let cancellation = context.cancellation();

        let symbols = self.available_compiler_known_symbols();

        let is_operator = |definition| {
            CompilerKnownOperationRole::ALL.iter().any(|role| {
                symbols
                    .operation_contract(*role)
                    .is_some_and(|contract| contract.trait_definition() == definition)
            })
        };

        for (_, definition) in self.participating_trait_members(context, name)? {
            if is_operator(definition) {
                continue;
            }

            for header in self.compatible_implementation_headers(definition, subject, cancellation)? {
                let matched = self.match_implementation_subject(
                    header.implementation(),
                    header.parameters(),
                    header.subject(),
                    subject,
                    cancellation,
                )?;

                let Some(substitution) = matched else {
                    continue;
                };

                let application = context
                    .semantic_values()
                    .substitute_trait_application(header.trait_application(), substitution)
                    .map_err(FactQueryError::SemanticValueStore)?;

                return self.missing_implementation_diagnostic(site, &[subject], application).map(Some);
            }
        }

        Ok(None)
    }

    /// Returns a parameter that an implementation for a type leaves without an argument. The type can't determine a
    /// parameter that appears only in the trait application. In the implementation itself, `Self` belongs to the
    /// application that the implementation fulfills, so it leaves nothing open.
    pub(super) fn undetermined_parameter(
        &self,
        site: &OperationSite<'_, '_>,
        implementation: ImplementationSymbolId,
        substitution: GenericSubstitutionId,
    ) -> Result<Option<GenericParameterSymbolId>, FactQueryError> {
        let context = site.binding_context;
        let values = context.semantic_values();
        let mut open = None;
        let mut is_self = true;

        for binding in values.generic_substitution_data(substitution).bindings() {
            if keeps_parameter(values, binding)? {
                open = open.or(Some(binding.parameter()));
            } else {
                is_self = false;
            }
        }

        if is_self && open.is_some() && self.is_declared_within(context, site.unit, implementation.into_any())? {
            return Ok(None);
        }

        Ok(open)
    }

    /// Says which parameter of an implementation a use of its member leaves without an argument.
    pub(super) fn undetermined_parameter_diagnostic(
        &self,
        site: &OperationSite<'_, '_>,
        name: &SymbolName,
        (implementation, substitution): (ImplementationSymbolId, GenericSubstitutionId),
    ) -> Result<Option<Diagnostic>, FactQueryError> {
        let context = site.binding_context;

        let Some(open) = self.undetermined_parameter(site, implementation, substitution)? else {
            return Ok(None);
        };

        let implementation = implementation.into_any();

        let parameter = context
            .member_name(open.into_any())
            .map_err(binding_query_error)?
            .expect("an inferred implementation parameter has a name");

        let diagnostic = missing_implementation(
            site.unit,
            site.expression,
            DiagnosticKind::CheckingUndeterminedImplementationParameter,
        )
        .with_arg(DiagnosticArg::referenced_name(DiagnosticName::of(name)))
        .with_arg(DiagnosticArg::declaration_name(DiagnosticName::of(parameter)))
        .with_note(DiagnosticNote::new(DiagnosticNoteKind::NameTraitArguments));

        // An implementation of another package has no source here.
        Ok(Some(match context.symbols().declaration_syntax_anchor(implementation) {
            Some(anchor) => diagnostic.with_related_location(DiagnosticRelatedLocation::new(
                DiagnosticRelatedLocationKind::SelectionCandidate,
                anchor.span(),
            )),
            None => diagnostic,
        }))
    }

    /// Reports each called member whose arguments selected an implementation with a parameter that nothing determines.
    /// `called` are the members of a unit before their calls selected one of their implementations.
    pub(in crate::compilation) fn undetermined_member_diagnostics<'resolution>(
        &self,
        context: &CompilationBindingContext<'_>,
        unit: &BoundUnit,
        called: impl IntoIterator<Item = &'resolution SemanticResolution>,
        selections: &CheckedSemanticSelections,
    ) -> Result<DiagnosticBag, FactQueryError> {
        let mut diagnostics = DiagnosticBag::new();

        for resolution in called {
            if resolution.member().is_none_or(|member| member.arms().is_empty()) {
                continue;
            }

            let expression = resolution.expression();

            let Some(SemanticSelection::Operation(SelectedOperation::Member(selected))) =
                selections.expression(expression)
            else {
                continue;
            };

            let Some(CallImplementation::Selected(implementation)) = selected.implementation() else {
                continue;
            };

            let Some(BoundExpression::MemberAccess(access)) = unit.view().expression(expression) else {
                panic!("a member access selects one of several implementations: {expression:?}");
            };

            let Some(BoundMemberSelector::Name(name)) = access.selector() else {
                panic!("a member function has a name, actual: {:?}", access.selector());
            };

            let implementation = context.semantic_values().implementation_instance_data(implementation);

            diagnostics.add_range(self.undetermined_parameter_diagnostic(
                &OperationSite::new(context, unit, expression),
                name,
                (implementation.definition(), implementation.substitution()),
            )?);
        }

        Ok(diagnostics)
    }

    /// Whether a unit belongs to a declaration or to something declared in it.
    fn is_declared_within(
        &self,
        context: &CompilationBindingContext<'_>,
        unit: &BoundUnit,
        declaration: AnySymbolId,
    ) -> Result<bool, FactQueryError> {
        let mut owner = context.symbols().symbol_for_key(unit.key().declared_owner());

        while let Some(symbol) = owner {
            if symbol == declaration {
                return Ok(true);
            }

            owner = context.containing_symbol(symbol).map_err(binding_query_error)?;
        }

        Ok(false)
    }

    fn unimported_implementation_diagnostic(
        &self,
        site: &OperationSite<'_, '_>,
        subjects: &[TypeId],
        needed: NeededTrait<'_>,
    ) -> Result<Option<Diagnostic>, FactQueryError> {
        let context = site.binding_context;

        let Some(found) = self.unimported_implementation_of_unit(context, site.unit.key(), subjects, needed)? else {
            return Ok(None);
        };

        let diagnostic = bray_checker::unimported_implementation_diagnostic(
            &self.checker_context(context.cancellation())?,
            expression_span(site.unit, site.expression),
            found.implementation,
            found.subject,
        )?;

        Ok(Some(diagnostic))
    }

    /// Returns the substitutions under which the constraints of the only implementation whose header fits `requirement`
    /// have to hold, one for each part when the implementation is for types with parts.
    pub(in crate::compilation) fn fitting_implementation(
        &self,
        requirement: ImplementationRequirementKey,
        cancellation: &CancellationToken,
    ) -> Result<Vec<GenericSubstitutionId>, FactQueryError> {
        match self.fitting_candidate(requirement, cancellation)? {
            Some(candidate) => Ok(self
                .constraint_substitutions(
                    candidate.implementation().into_any(),
                    candidate.substitution(),
                    cancellation,
                )?
                .into_each()),
            None => Ok(Vec::new()),
        }
    }

    /// Returns the only implementation whose header fits `requirement`. An implementation for every type only counts when no
    /// other one fits.
    pub(in crate::compilation) fn fitting_candidate(
        &self,
        requirement: ImplementationRequirementKey,
        cancellation: &CancellationToken,
    ) -> Result<Option<ImplementationCandidate>, FactQueryError> {
        let values = self.semantic_value_store()?;
        let candidates = self.implementation_candidate_set_result_with_cancellation(requirement, cancellation)?;

        let mut own = Vec::new();
        let mut general = Vec::new();

        for candidate in candidates.value().candidates() {
            let header = self
                .participating_implementation_header(candidate.implementation(), cancellation)?
                .expect("a candidate participates");

            if header.is_for_parts() || !matches!(values.type_data(header.subject()), TypeData::TypeParameter(_)) {
                own.push(candidate);
            } else {
                general.push(candidate);
            }
        }

        let fitting = if own.is_empty() {
            general
        } else {
            own
        };

        let [candidate] = fitting[..] else {
            return Ok(None);
        };

        // The constraints of a candidate are shared.
        Ok(Some(candidate.clone()))
    }

    /// Returns the first type with an implementation that a `using` declaration has to bring in, so that each of the
    /// `missing` types implements its trait. Returns nothing when an import can't help with one of them, or when one of
    /// the constraints on what the implementations give, the `dependent` ones, doesn't hold with them.
    pub(in crate::compilation) fn unimported_implementation_of_constraints(
        &self,
        context: &CompilationBindingContext<'_>,
        unit: &BoundUnitKey,
        missing: &[(TypeId, TraitApplicationId)],
        dependent: &[CheckedConstraintKind],
    ) -> Result<Option<(TypeId, ImplementationSymbolId)>, FactQueryError> {
        let mut found = Vec::with_capacity(missing.len());

        for &(subject, application) in missing {
            let Some(unimported) = self.unimported_implementation_of_trait(context, unit, subject, application)? else {
                return Ok(None);
            };

            found.push(unimported);
        }

        let checker = self
            .checker_context(context.cancellation())?
            .with_implementation_witnesses(found.iter().map(|unimported| unimported.instance));

        // The check of the candidate already reported what is wrong with a constraint.
        let mut reported = DiagnosticBag::new();
        let mut normalizer = TypeNormalizer::new(&checker, None);

        let known = constraint_evidence(&unit_generic_constraints(context, unit, &mut reported)?)
            .into_iter()
            .collect::<BTreeSet<_>>();

        for &constraint in dependent {
            if bray_checker::constraint_follows(&checker, constraint, &known, &mut reported)? {
                continue;
            }

            // What an implementation gives can need another one that isn't imported.
            let CheckedConstraintKind::TraitSatisfaction { subject, application } =
                normalizer.normalize_constraint_types(constraint)?
            else {
                return Ok(None);
            };

            if self
                .unimported_implementation_of_trait(context, unit, subject, application)?
                .is_none()
            {
                return Ok(None);
            }
        }

        Ok(found.first().map(|unimported| (unimported.subject, unimported.implementation)))
    }

    /// Returns an implementation that a `using` declaration could bring in so that a type implements a trait or meets a
    /// refinement.
    fn unimported_implementation_of_trait(
        &self,
        context: &CompilationBindingContext<'_>,
        unit: &BoundUnitKey,
        subject: TypeId,
        application: TraitApplicationId,
    ) -> Result<Option<UnimportedImplementation>, FactQueryError> {
        // Nothing implements a refinement, only the trait that it refines.
        let refined = applied_refined_trait_application(context, application).map_err(binding_query_error)?;
        let needed = NeededTrait::Application(refined.unwrap_or(application));

        let Some(found) = self.unimported_implementation_of_unit(context, unit, &[subject], needed)? else {
            return Ok(None);
        };

        if refined.is_some()
            && !self.implementation_meets_refinement(
                (subject, application),
                found.instance,
                &[],
                context.cancellation(),
            )?
        {
            return Ok(None);
        }

        Ok(Some(found))
    }

    /// Returns an implementation that a `using` declaration could bring in for one of the subjects, where the constraints
    /// around a unit hold.
    fn unimported_implementation_of_unit(
        &self,
        context: &CompilationBindingContext<'_>,
        unit: &BoundUnitKey,
        subjects: &[TypeId],
        needed: NeededTrait<'_>,
    ) -> Result<Option<UnimportedImplementation>, FactQueryError> {
        // The search for an imported implementation already reported what is wrong with a constraint.
        let constraints = unit_generic_constraints(context, unit, &mut DiagnosticBag::new())?;
        let evidence = constraint_evidence(&constraints);

        self.unimported_implementation(context, subjects, needed, ConstraintEvidence::new(&evidence))
    }
}

/// Whether an argument of a substitution is the parameter itself, because nothing gave it a value.
fn keeps_parameter(values: &SemanticValueStore, binding: &GenericBinding) -> Result<bool, FactQueryError> {
    values
        .intern_generic_parameter_argument(binding.parameter())
        .map(|open| binding.argument() == open)
        .map_err(FactQueryError::SemanticValueStore)
}

fn missing_implementation(unit: &BoundUnit, expression: BoundExpressionId, kind: DiagnosticKind) -> Diagnostic {
    let span = expression_span(unit, expression);

    Diagnostic::new(kind, SeverityKind::Error)
        .with_primary_span(span)
        .with_label(DiagnosticLabel::primary(DiagnosticLabelKind::SelectionFailure, span))
}
