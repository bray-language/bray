use bray_binder::SymbolQueryProvider;
use bray_checker::{CheckerRequestContext, CheckerUnitView};
use bray_compiler_known::RepresentationRole;
use bray_diagnostics::{
    Diagnostic, DiagnosticArg, DiagnosticBag, DiagnosticKind, DiagnosticLabel, DiagnosticLabelKind, DiagnosticName,
    DiagnosticNote, DiagnosticNoteKind, DiagnosticStoredTypeProblem, SeverityKind,
};
use bray_source::SourceSpan;
use bray_symbols::{
    AnySymbolId, CheckedConstraintKind, ConstantTermData, ConstantTermId, GenericArgument,
    GenericConstraintObligationKey, GenericConstraintsQuery, GenericDeclarationTemplateQuery, GenericOwnerId,
    GenericSubstitutionId, ImplementationSymbolId, InherentTypeMemberSymbolId, ProofOutcome, SemanticValueStore,
    SymbolQueryRequest, TypeData, TypeExpressionTemplate, TypeExpressionTemplatePart, TypeId,
};

use crate::compilation::binder::binding_query_error;
use crate::compilation::checker::CompilationCheckerContext;
use crate::compilation::operation::{enclosing_generic_constraints, inapplicable_member_diagnostic};
use crate::compilation::state::Compilation;
use crate::fact::{CancellationToken, FactQueryError};

impl Compilation {
    /// Reports the parts of a type written at `place` that its arguments don't allow.
    pub(super) fn report_written_type(
        &self,
        place: TypePlace<'_, '_>,
        template: &TypeExpressionTemplate,
        span: SourceSpan,
        cancellation: &CancellationToken,
        diagnostics: &mut DiagnosticBag,
    ) -> Result<(), FactQueryError> {
        let Some(ty) = self.resolve_declared_type(template, cancellation)? else {
            return Ok(());
        };

        // A type member is only a name for a type. What uses the name for a place is checked.
        let is_type_member = matches!(
            place,
            TypePlace::Declaration(AnySymbolId::InherentTypeMember(_) | AnySymbolId::TraitTypeFulfillment(_))
        );

        self.report_type_applications(place, [ty], span, cancellation, diagnostics)?;
        self.report_named_type_members(place, [ty], span, cancellation, diagnostics)?;

        if !is_type_member
            && let Some(problem) = bray_checker::stored_type_problem(&self.checker_context(cancellation)?, ty)?
            && !(problem == DiagnosticStoredTypeProblem::UnknownSize && names_storage(place))
        {
            diagnostics.add(bray_checker::invalid_stored_type_diagnostic(span, problem));
        }

        let mut members = Vec::new();

        template.visit(&mut |part| {
            if let TypeExpressionTemplatePart::Type(TypeExpressionTemplate::InherentTypeMember {
                member,
                implementation,
                ..
            }) = part
            {
                members.push((*member, *implementation));
            }
        });

        for (member, implementation) in members {
            self.report_type_member(place, (member, implementation), span, cancellation, diagnostics)?;
        }

        Ok(())
    }

    /// Reports a type member of an implementation whose `with(...)` clause isn't proven for the written type, and that
    /// type's own applications.
    fn report_type_member(
        &self,
        place: TypePlace<'_, '_>,
        (member, implementation): (InherentTypeMemberSymbolId, GenericSubstitutionId),
        span: SourceSpan,
        cancellation: &CancellationToken,
        diagnostics: &mut DiagnosticBag,
    ) -> Result<(), FactQueryError> {
        let values = self.semantic_value_store()?;
        let context = self.binding_context(cancellation)?;
        let owner = values.generic_substitution_data(implementation).owner();

        let implementing = ImplementationSymbolId::try_from_any(owner.symbol())
            .expect("the arguments of a type member belong to its implementation");

        // The declarations of the implementation and of the constraints report their own errors.
        let mut reported = DiagnosticBag::new();

        let subject = self.resolve_implementation_self_type(&context, implementing, &mut reported)?;

        let subject = values
            .substitute_type(subject, implementation)
            .map_err(FactQueryError::SemanticValueStore)?;

        self.report_type_applications(place, [subject], span, cancellation, diagnostics)?;

        let outcome = self.constraint_outcome_at(
            place,
            GenericConstraintObligationKey::new(owner, implementation),
            cancellation,
        )?;

        if matches!(outcome, ProofOutcome::Disproven | ProofOutcome::Unknown) {
            diagnostics.add(inapplicable_member_diagnostic(&context, member.into(), subject, span)?);
        }

        Ok(())
    }

    /// Returns a written type with the values of its constant arguments.
    pub(super) fn applied_type(&self, ty: TypeId, cancellation: &CancellationToken) -> Result<TypeId, FactQueryError> {
        // An argument without a value has its own error where it is written.
        let mut reported = DiagnosticBag::new();

        bray_checker::normalize_type_valued_members(&self.checker_context(cancellation)?, ty, &mut reported)
            .map_err(FactQueryError::from)
    }

    /// Decides the constraints of a declaration for arguments that are written at `place`.
    fn constraint_outcome_at(
        &self,
        place: TypePlace<'_, '_>,
        obligation: GenericConstraintObligationKey,
        cancellation: &CancellationToken,
    ) -> Result<ProofOutcome, FactQueryError> {
        // The declarations of the constraints report their own errors.
        let mut reported = DiagnosticBag::new();

        match place {
            TypePlace::Unit(request) => bray_checker::generic_constraint_outcome(request, obligation, &mut reported)
                .map_err(FactQueryError::from),
            TypePlace::Declaration(declaration) => {
                let context = self.binding_context(cancellation)?;
                let known = enclosing_generic_constraints(&context, declaration, &mut reported)?;
                let checker = CompilationCheckerContext::new(context).with_type_constraints(&known);

                bray_checker::declared_constraint_outcome(&checker, declaration, obligation, &mut reported)
                    .map_err(FactQueryError::from)
            }
            TypePlace::Subject(_) => {
                let template = self
                    .binding_context(cancellation)?
                    .resolve_symbol_query(SymbolQueryRequest::<GenericDeclarationTemplateQuery>::new(
                        obligation.owner(),
                    ))
                    .map_err(binding_query_error)?;

                Ok(
                    if self.generic_declaration_disproven(template.value(), obligation.substitution(), cancellation)? {
                        ProofOutcome::Disproven
                    } else {
                        ProofOutcome::Proven
                    },
                )
            }
        }
    }

    /// Reports each application of a generic type or trait inside some types whose `with(...)` clause doesn't hold at
    /// `place`. The arguments decide the clause when they are all known. Otherwise what `place` states has to prove it.
    pub(super) fn report_type_applications(
        &self,
        place: TypePlace<'_, '_>,
        types: impl IntoIterator<Item = TypeId>,
        span: SourceSpan,
        cancellation: &CancellationToken,
        diagnostics: &mut DiagnosticBag,
    ) -> Result<(), FactQueryError> {
        let values = self.semantic_value_store()?;
        let mut failed = Vec::new();

        // The declaration that `Self` stands for checks its own conditions, so only what is written counts here.
        for ty in types.into_iter().flat_map(|ty| type_applications(values, ty)) {
            let applied = self.applied_type(ty, cancellation)?;

            let Some((definition, substitution)) = applied_declaration(values, applied) else {
                continue;
            };

            let owner = GenericOwnerId::try_new(definition).expect("a named type or trait owns its constraints");
            let obligation = GenericConstraintObligationKey::new(owner, substitution);
            let concrete = values.substitution_is_concrete(substitution);

            let outcome = if concrete {
                self.generic_constraint_satisfaction_with_cancellation(obligation, cancellation)
                    .map(|outcome| *outcome.value())
            } else {
                self.constraint_outcome_at(place, obligation, cancellation)
            };

            let unmet = match outcome {
                Ok(ProofOutcome::Disproven) => true,
                Ok(ProofOutcome::Unknown) => !concrete,
                Ok(ProofOutcome::Proven | ProofOutcome::Recovered) => false,
                // The clause itself names the type, as in `with(N == Loop<1>.SIZE)`. Every other use checks it.
                Err(FactQueryError::Cycle(_)) => continue,
                Err(error) => return Err(error),
            };

            if unmet && !failed.iter().any(|(application, _)| *application == applied) {
                failed.push((applied, concrete.then_some(obligation)));
            }
        }

        if failed.is_empty() {
            return Ok(());
        }

        let checker = self.checker_context(cancellation)?;

        for (application, obligation) in failed {
            let constraint = match obligation {
                Some(obligation) => self.unmet_constraint_name(obligation, cancellation)?,
                None => None,
            };

            let name = constraint.map(|name| {
                DiagnosticNote::new(DiagnosticNoteKind::NameUnmetTypeConstraint)
                    .with_arg(DiagnosticArg::referenced_name(name))
            });

            let error = Diagnostic::new(DiagnosticKind::CheckingGenericTypeConstraintUnsatisfied, SeverityKind::Error)
                .with_arg(DiagnosticArg::actual_type(
                    bray_checker::diagnostic_type(&checker, application).map_err(FactQueryError::from)?,
                ))
                .with_primary_span(span)
                .with_label(DiagnosticLabel::primary(DiagnosticLabelKind::UnsatisfiedTypeConstraint, span));

            diagnostics.add(
                name.into_iter()
                    .fold(error, Diagnostic::with_note)
                    .with_note(DiagnosticNote::new(DiagnosticNoteKind::MeetTypeConstraints)),
            );
        }

        Ok(())
    }

    /// Returns the name of the first constraint that some known arguments don't meet, if a single declaration states it.
    fn unmet_constraint_name(
        &self,
        obligation: GenericConstraintObligationKey,
        cancellation: &CancellationToken,
    ) -> Result<Option<DiagnosticName>, FactQueryError> {
        let context = self.binding_context(cancellation)?;

        let constraints = context
            .resolve_symbol_query(SymbolQueryRequest::<GenericConstraintsQuery>::new(obligation.owner()))
            .map_err(binding_query_error)?;

        for constraint in constraints.value().constraints() {
            let constraint = constraint.kind();
            let applied = self.applied_condition(constraint, obligation.substitution(), cancellation)?;

            if self.closed_condition_outcome(applied, cancellation)? != ProofOutcome::Disproven {
                continue;
            }

            let values = self.semantic_value_store()?;

            let declaration = match constraint {
                CheckedConstraintKind::Condition { condition, .. } => return Ok(Some(DiagnosticName::of(&condition))),
                CheckedConstraintKind::TraitSatisfaction { application, .. } => {
                    Some(values.trait_application_data(application).definition().into())
                }
                CheckedConstraintKind::Predicate(predicate) => predicate
                    .condition()
                    .and_then(|condition| called_declaration(values, condition)),
                CheckedConstraintKind::TypeEquality { .. } => None,
            };

            let Some(declaration) = declaration else {
                return Ok(None);
            };

            return Ok(context
                .member_name(declaration)
                .map_err(binding_query_error)?
                .map(DiagnosticName::of));
        }

        Ok(None)
    }
}

/// Returns the function or the predicate that a condition calls, if it is one call.
fn called_declaration(values: &SemanticValueStore, condition: ConstantTermId) -> Option<AnySymbolId> {
    match values.constant_term_data(condition) {
        ConstantTermData::Typed { term, .. } => called_declaration(values, *term),
        ConstantTermData::Call { callable, .. } => Some(values.callable_instance_data(*callable).definition().symbol()),
        ConstantTermData::PredicateCall { predicate, .. } => Some(predicate.definition().into_any()),
        _ => None,
    }
}

/// Where a type is written, which decides what its arguments are known to meet.
#[derive(Clone, Copy)]
pub(super) enum TypePlace<'view, 'compilation> {
    /// Code, such as a body.
    Unit(CheckerUnitView<'view, CompilationCheckerContext<'compilation>>),
    /// The surface of a declaration, such as its signature.
    Declaration(AnySymbolId),
    /// The type that an implementation is for. It exists only for arguments that meet its clauses, so only what its
    /// arguments disprove is wrong.
    Subject(ImplementationSymbolId),
}

/// Whether a type belongs to a static. A foreign static names storage of another library, so its type can have an unknown
/// size. No other static can have a value of such a type.
const fn names_storage(place: TypePlace<'_, '_>) -> bool {
    matches!(place, TypePlace::Declaration(AnySymbolId::Static(_)))
}

/// Returns the declaration that a type applies, with its generic arguments.
pub(super) fn applied_declaration(
    values: &SemanticValueStore,
    ty: TypeId,
) -> Option<(AnySymbolId, GenericSubstitutionId)> {
    match values.type_data(ty) {
        TypeData::Named { definition, substitution } => Some((definition.into_any(), *substitution)),
        TypeData::TraitView(application) => {
            let application = values.trait_application_data(*application);

            Some((AnySymbolId::from(application.definition()), application.substitution()))
        }
        _ => None,
    }
}

/// Whether a type is a raw pointer to data. It declares its element like a field, but holds only the address, so the size
/// of the element can be unknown.
pub(super) fn is_data_pointer(checker: &CompilationCheckerContext<'_>, ty: TypeId) -> bool {
    matches!(
        checker
            .available_compiler_known_symbols()
            .type_representation(checker.semantic_values(), ty),
        Some(RepresentationRole::RawPointer | RepresentationRole::DevicePointer)
    )
}

/// Returns the named types and trait views inside a type, the innermost ones first.
pub(super) fn type_applications(values: &SemanticValueStore, ty: TypeId) -> Vec<TypeId> {
    let mut applications = Vec::new();

    add_type_applications(values, ty, &mut applications);

    applications
}

fn add_type_applications(values: &SemanticValueStore, ty: TypeId, applications: &mut Vec<TypeId>) {
    match values.type_data(ty) {
        TypeData::Named { .. } | TypeData::TraitView(_) => {
            let (_, substitution) = applied_declaration(values, ty).expect("the type applies a declaration");

            for binding in values.generic_substitution_data(substitution).bindings() {
                if let GenericArgument::Type(argument) = binding.argument() {
                    add_type_applications(values, argument, applications);
                }
            }

            applications.push(ty);
        }
        TypeData::Borrow { target: part, .. }
        | TypeData::Array { element: part, .. }
        | TypeData::FlexibleArray(part)
        | TypeData::Slice(part)
        | TypeData::Nullable(part)
        | TypeData::OwnedIndirection { target: part, .. } => {
            add_type_applications(values, *part, applications);
        }
        TypeData::Tuple(elements) => {
            for element in elements.iter() {
                add_type_applications(values, *element, applications);
            }
        }
        TypeData::Callable(callable) => {
            for parameter in callable.parameters() {
                add_type_applications(values, parameter.ty(), applications);
            }

            add_type_applications(values, callable.result(), applications);
        }
        TypeData::Error
        | TypeData::ExactInteger { .. }
        | TypeData::Generator(_)
        | TypeData::ContextualSelf(_)
        | TypeData::TypeParameter(_)
        | TypeData::TypeValuedMemberProjection { .. } => {}
    }
}
