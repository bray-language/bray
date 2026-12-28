//! Type members of traits that a declaration or a body names, as in `T(Source).Item`.

use bray_diagnostics::DiagnosticBag;
use bray_source::SourceSpan;
use bray_symbols::{CheckedConstraintKind, SemanticReference, TypeId};

use super::application::TypePlace;
use crate::compilation::Compilation;
use crate::compilation::implementation::has_overlap;
use crate::compilation::operation::inapplicable_member_diagnostic;
use crate::compilation::type_cycles::named_type_members;
use crate::fact::{CancellationToken, FactQueryError};

impl Compilation {
    /// Reports each type member that some types name at `place` of a type that isn't known to implement the trait there.
    pub(super) fn report_named_type_members(
        &self,
        place: TypePlace<'_, '_>,
        types: impl IntoIterator<Item = TypeId>,
        span: SourceSpan,
        cancellation: &CancellationToken,
        diagnostics: &mut DiagnosticBag,
    ) -> Result<(), FactQueryError> {
        let values = self.semantic_value_store()?;
        let mut failed = Vec::new();

        for named in types
            .into_iter()
            .flat_map(|ty| named_type_members(values, SemanticReference::Type(ty)))
        {
            let constraint = CheckedConstraintKind::TraitSatisfaction {
                subject: named.subject,
                application: named.application,
            };

            if !failed.contains(&named) && !self.constraint_follows_at(place, constraint, cancellation)? {
                failed.push(named);
            }
        }

        // A subject that names a missing member itself has the first error.
        let is_first = |ty| {
            !named_type_members(values, SemanticReference::Type(ty))
                .iter()
                .any(|named| failed.contains(named))
        };

        for named in failed.iter().filter(|named| is_first(named.subject)) {
            diagnostics.add(inapplicable_member_diagnostic(
                &self.binding_context(cancellation)?,
                named.member.into(),
                named.subject,
                span,
            )?);
        }

        Ok(())
    }

    fn constraint_follows_at(
        &self,
        place: TypePlace<'_, '_>,
        constraint: CheckedConstraintKind,
        cancellation: &CancellationToken,
    ) -> Result<bool, FactQueryError> {
        // The declarations of the constraints report their own errors.
        let mut reported = DiagnosticBag::new();

        let mut in_declaration = |declaration| {
            bray_checker::constraint_follows_in_declaration(
                &self.checker_context(cancellation)?,
                declaration,
                constraint,
                &mut reported,
            )
            .map_err(FactQueryError::from)
        };

        let follows = match place {
            TypePlace::Declaration(declaration) => in_declaration(declaration)?,
            TypePlace::Subject(implementation) => in_declaration(implementation.into_any())?,
            TypePlace::Unit(request) => bray_checker::constraint_follows_in_unit(request, constraint, &mut reported)?,
        };

        // Overlapping implementations give the member, and have the error.
        Ok(follows || has_overlap(&reported))
    }
}
