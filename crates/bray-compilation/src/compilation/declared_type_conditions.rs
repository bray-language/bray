//! The check of what a struct or union states about itself.

use bray_binder::SymbolQueryProvider;
use bray_diagnostics::{
    Diagnostic, DiagnosticArg, DiagnosticBag, DiagnosticKind, DiagnosticLabel, DiagnosticLabelKind, DiagnosticName,
    DiagnosticNote, DiagnosticNoteKind, SeverityKind,
};
use bray_symbols::{
    GenericConstraintTemplate, GenericDeclarationTemplateQuery, GenericOwnerId, GenericTypeConstraintsQuery,
    NamedTypeSymbolId, SelfTypeContext, SymbolQueryRequest, TypeCondition, TypeData, TypeId,
};

use super::Compilation;
use super::binder::binding_query_error;
use super::stated_conditions::stated_conditions;
use super::substitution::open_named_type;
use super::type_parts::TypePart;
use crate::fact::{CancellationToken, FactQueryError};

impl Compilation {
    /// Checks the type conditions that a struct or union states about itself against its parts.
    pub(in crate::compilation) fn declared_type_condition_diagnostics(
        &self,
        definition: NamedTypeSymbolId,
        cancellation: &CancellationToken,
    ) -> Result<DiagnosticBag, FactQueryError> {
        let owner = GenericOwnerId::try_new(definition.into_any()).expect("a named type owns its static constraints");
        let context = self.binding_context(cancellation)?;

        let template = context
            .resolve_symbol_query(SymbolQueryRequest::<GenericDeclarationTemplateQuery>::new(owner))
            .map_err(binding_query_error)?;

        let checked = context
            .resolve_symbol_query(SymbolQueryRequest::<GenericTypeConstraintsQuery>::new(owner))
            .map_err(binding_query_error)?;

        let mut diagnostics = DiagnosticBag::new();

        // A clause with errors was reported where it is written.
        if checked.diagnostics().has_errors() {
            return Ok(diagnostics);
        }

        let values = self.semantic_value_store()?;
        let ty = open_named_type(&context, definition)?;
        let own = values.intern_type(TypeData::ContextualSelf(SelfTypeContext::NamedType(definition)))?;
        let constraints = checked.value().constraints();

        let premises = stated_conditions(constraints)
            .filter(|(_, subject)| *subject != own && *subject != ty)
            .collect::<Vec<_>>();

        for constraint in template.value().constraints() {
            let GenericConstraintTemplate::Condition { ordinal, unit, condition, .. } = constraint else {
                continue;
            };

            let subject = constraints
                .iter()
                .find(|checked| checked.ordinal() == *ordinal)
                .and_then(|checked| checked.condition_requirement())
                .map(|(_, subject)| subject);

            if subject.is_none_or(|subject| subject != own && subject != ty)
                || self.type_condition_holds(*condition, ty, &premises, cancellation)?
            {
                continue;
            }

            let span = unit.span();
            let checker = self.checker_context(cancellation)?;

            let diagnostic = match self.blocking_field(*condition, definition, &premises, cancellation)? {
                Some(TypePart { field: Some(field), ty: part, .. }) => {
                    let symbols = self.symbol_graph()?;
                    let name = symbols.member_name(field).expect("a field has a name");

                    Diagnostic::new(DiagnosticKind::CheckingTypeConditionFieldNotSatisfied, SeverityKind::Error)
                        .with_arg(DiagnosticArg::declaration_name(DiagnosticName::of(&condition)))
                        .with_arg(DiagnosticArg::referenced_name(DiagnosticName::of(name)))
                        .with_arg(DiagnosticArg::actual_type(
                            bray_checker::diagnostic_type(&checker, part).map_err(FactQueryError::from)?,
                        ))
                        .with_note(DiagnosticNote::new(DiagnosticNoteKind::ChangeFieldTypeOrStateCondition))
                }
                _ => Diagnostic::new(DiagnosticKind::CheckingTypeConditionNotSatisfied, SeverityKind::Error)
                    .with_arg(DiagnosticArg::actual_type(
                        bray_checker::diagnostic_type(&checker, ty).map_err(FactQueryError::from)?,
                    ))
                    .with_arg(DiagnosticArg::declaration_name(DiagnosticName::of(&condition)))
                    .with_note(DiagnosticNote::new(DiagnosticNoteKind::StateConditionForTypeParameters)),
            };

            diagnostics.add(
                diagnostic
                    .with_primary_span(span)
                    .with_label(DiagnosticLabel::primary(DiagnosticLabelKind::UnsatisfiedTypeCondition, span)),
            );
        }

        Ok(diagnostics)
    }

    /// Returns the first field of a struct or union whose type keeps a type condition from holding for the type, where
    /// `premises` are the conditions that the declaration states about its type parameters.
    fn blocking_field(
        &self,
        condition: TypeCondition,
        definition: NamedTypeSymbolId,
        premises: &[(TypeCondition, TypeId)],
        cancellation: &CancellationToken,
    ) -> Result<Option<TypePart>, FactQueryError> {
        let ty = open_named_type(&self.binding_context(cancellation)?, definition)?;

        let TypeData::Named { substitution, .. } = self.semantic_value_store()?.type_data(ty) else {
            panic!("an open named type is named");
        };

        // The representation of a type doesn't follow from one of its fields.
        if condition.is_about_representation() {
            return Ok(None);
        }

        for part in self
            .type_fields(definition, *substitution, cancellation)?
            .unwrap_or_default()
            .iter()
        {
            if !self.type_condition_holds(condition, part.ty, premises, cancellation)? {
                return Ok(Some(*part));
            }
        }

        Ok(None)
    }
}
