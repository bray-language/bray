//! Traits that a type asks for with `@parts(...)` although it already has them.

use bray_diagnostics::{
    Diagnostic, DiagnosticArg, DiagnosticKind, DiagnosticLabel, DiagnosticLabelKind, DiagnosticNote,
    DiagnosticNoteKind, SeverityKind,
};
use bray_symbols::{ImplementationSelectionCandidate, NamedTypeSymbolId, TraitSymbolId, TypeData};

use crate::compilation::Compilation;
use crate::compilation::implementation::ImplementationHeader;
use crate::compilation::overlap::implementation_headers_overlap;
use crate::compilation::substitution::open_named_type;
use crate::fact::{CancellationToken, FactQueryError};

impl Compilation {
    /// Whether two implementations of a trait can only be for the same type where its declaration asks for the trait. One
    /// that constructs a value is for structs and unions only, so it never is for a tuple. Whether an unmarked one for
    /// any type covers a struct or a union is up to the check of the declaration.
    pub(in crate::compilation::implementation) fn meet_only_at_declarations(
        &self,
        left: &ImplementationHeader,
        right: &ImplementationHeader,
        cancellation: &CancellationToken,
    ) -> Result<bool, FactQueryError> {
        let values = self.semantic_value_store()?;

        for (header, other) in [(left, right), (right, left)] {
            if header.is_for_parts()
                && !other.is_for_parts()
                && let TypeData::TypeParameter(_) | TypeData::Tuple(_) = values.type_data(other.subject())
                && let Some(parts) = self.as_parts_implementation(header.implementation(), cancellation)?
                && !parts.is_for_tuples
            {
                return Ok(true);
            }
        }

        Ok(false)
    }

    /// Returns the error of [`repeated_part_trait`](Self::repeated_part_trait) for the type that a candidate for its
    /// parts is for.
    pub(in crate::compilation::implementation) fn repeated_part_trait_of(
        &self,
        candidate: &ImplementationSelectionCandidate,
        cancellation: &CancellationToken,
    ) -> Result<Option<Diagnostic>, FactQueryError> {
        let values = self.semantic_value_store()?;
        let instance = values.implementation_instance_data(candidate.instance());

        let Some(parts) = self.as_parts_implementation(instance.definition(), cancellation)? else {
            return Ok(None);
        };

        match values.type_data(parts.whole_type(values, instance.substitution())) {
            TypeData::Named { definition: subject, .. } => {
                self.repeated_part_trait(*subject, parts.named(values), cancellation)
            }
            _ => Ok(None),
        }
    }

    /// Returns the error of a type of this package whose `@parts(...)` names a trait that an implementation for any type
    /// also gives it.
    pub(in crate::compilation::implementation) fn repeated_part_trait(
        &self,
        subject: NamedTypeSymbolId,
        definition: TraitSymbolId,
        cancellation: &CancellationToken,
    ) -> Result<Option<Diagnostic>, FactQueryError> {
        let (Some(span), Some(parts)) = (
            self.part_trait_span(subject, definition, cancellation)?,
            self.parts_implementation(definition, cancellation)?,
        ) else {
            return Ok(None);
        };

        let values = self.semantic_value_store()?;
        let open = open_named_type(&self.binding_context(cancellation)?, subject)?;
        let application = parts.requirement(values, open)?.trait_application();
        let implemented = values.trait_application_data(application).definition();

        let marked = self
            .participating_implementation_header(parts.symbol, cancellation)?
            .expect("a marked implementation participates")
            .with_application(open, application);

        for header in &self.compatible_implementation_headers(implemented, open, cancellation)? {
            if header.is_for_parts() || !matches!(values.type_data(header.subject()), TypeData::TypeParameter(_)) {
                continue;
            }

            let header = self.evaluated_implementation_header(header, cancellation)?;

            // The marked implementation can have more parameters, and only some of their arguments overlap.
            let Some(substitutions) = implementation_headers_overlap(&header, &marked, values)? else {
                continue;
            };

            if self.generic_declaration_excluded(header.generic(), substitutions[0], cancellation)?
                || self.generic_declaration_excluded(marked.generic(), substitutions[1], cancellation)?
            {
                continue;
            }

            let checker = self.checker_context(cancellation)?;
            let ty = bray_checker::diagnostic_type(&checker, open).map_err(FactQueryError::from)?;
            let implemented = bray_checker::diagnostic_applied_trait(&checker, application)?;

            return Ok(Some(
                Diagnostic::new(DiagnosticKind::CheckingOverlappingImplementation, SeverityKind::Error)
                    .with_primary_span(span)
                    .with_label(DiagnosticLabel::primary(DiagnosticLabelKind::OverlappingImplementation, span))
                    // The message names both types, which are the same here.
                    .with_arg(DiagnosticArg::actual_type(ty.clone()))
                    .with_arg(DiagnosticArg::expected_type(implemented.clone()))
                    .with_arg(DiagnosticArg::conflicting_type(ty))
                    .with_note(
                        DiagnosticNote::new(DiagnosticNoteKind::LeaveOutPartTrait)
                            .with_arg(DiagnosticArg::expected_type(implemented)),
                    ),
            ));
        }

        Ok(None)
    }
}
