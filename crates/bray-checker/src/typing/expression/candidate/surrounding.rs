//! What the declarations around a place let it rely on.

use std::collections::BTreeSet;

use bray_diagnostics::{DiagnosticBag, DiagnosticResult};
use bray_symbols::{
    AnySymbolId, CheckedConstraintKind, GenericConstraintsQuery, GenericOwnerId, GenericTypeConstraintsQuery,
    SymbolQueryRequest,
};

use crate::{CheckerQueryResult, CheckerRequestContext, CheckerSemanticQueryProvider};

/// Returns the normalized constraints of the caller's generic scopes.
pub fn active_constraint_evidence<C>(
    context: &C,
    semantic_context: &crate::SemanticUnitContext,
    diagnostics: &mut DiagnosticBag,
) -> CheckerQueryResult<Vec<CheckedConstraintKind>, C::UpstreamError>
where
    C: CheckerRequestContext
        + CheckerSemanticQueryProvider<GenericConstraintsQuery>
        + CheckerSemanticQueryProvider<GenericTypeConstraintsQuery>
        + ?Sized,
{
    let mut normalizer = crate::TypeNormalizer::new(context, None);
    let active = active_generic_constraints(context, semantic_context, diagnostics, &mut normalizer)?;

    Ok(active.into_iter().collect())
}

pub(super) fn active_generic_constraints<C>(
    context: &C,
    semantic_context: &crate::SemanticUnitContext,
    diagnostics: &mut DiagnosticBag,
    normalizer: &mut crate::TypeNormalizer<'_, C>,
) -> CheckerQueryResult<BTreeSet<CheckedConstraintKind>, C::UpstreamError>
where
    C: CheckerRequestContext
        + CheckerSemanticQueryProvider<GenericConstraintsQuery>
        + CheckerSemanticQueryProvider<GenericTypeConstraintsQuery>
        + ?Sized,
{
    let Some(owner) = context.symbols().symbol_for_key(semantic_context.key().declared_owner()) else {
        panic!("bound generic context retains its declaration identity");
    };

    let mut active = surrounding_constraints(context, owner, diagnostics, normalizer, |owner| {
        context.generic_constraint_scope(semantic_context, owner)
    })?;

    let (placed, reported) = context.placement_constraints(semantic_context)?.into_parts();

    diagnostics.extend(reported);

    for constraint in placed {
        active.insert(normalizer.normalize_constraint(constraint)?.kind());
    }

    diagnostics.extend(normalizer.take_diagnostics());

    Ok(active)
}

/// Returns the normalized constraints of a declaration and of the declarations around it, as far as `scope` lets the
/// caller rely on them.
fn surrounding_constraints<C>(
    context: &C,
    mut owner: AnySymbolId,
    diagnostics: &mut DiagnosticBag,
    normalizer: &mut crate::TypeNormalizer<'_, C>,
    scope: impl Fn(GenericOwnerId) -> CheckerQueryResult<DiagnosticResult<crate::GenericConstraintScope>, C::UpstreamError>,
) -> CheckerQueryResult<BTreeSet<CheckedConstraintKind>, C::UpstreamError>
where
    C: CheckerRequestContext
        + CheckerSemanticQueryProvider<GenericConstraintsQuery>
        + CheckerSemanticQueryProvider<GenericTypeConstraintsQuery>
        + ?Sized,
{
    let mut active = BTreeSet::new();

    loop {
        if let Some(generic_owner) = GenericOwnerId::try_new(owner) {
            let scope = scope(generic_owner)?;

            diagnostics.extend(scope.diagnostics().iter().cloned());

            let constraints = match scope.value() {
                crate::GenericConstraintScope::Unavailable => {
                    let Some(container) = context.symbols().containing_symbol(owner) else {
                        break;
                    };

                    owner = container;
                    continue;
                }
                crate::GenericConstraintScope::TypeHeader => {
                    context
                        .resolve_symbol_query(SymbolQueryRequest::<GenericTypeConstraintsQuery>::new(generic_owner))?
                }
                crate::GenericConstraintScope::Complete => {
                    context.resolve_symbol_query(SymbolQueryRequest::<GenericConstraintsQuery>::new(generic_owner))?
                }
            };

            if constraints.diagnostics().has_errors() {
                diagnostics.extend(constraints.diagnostics().iter().cloned());
            } else {
                for constraint in constraints.value().constraints() {
                    active.insert(normalizer.normalize_constraint(*constraint)?.kind());
                }

                diagnostics.extend(normalizer.take_diagnostics());
            }
        }

        let Some(container) = context.symbols().containing_symbol(owner) else {
            break;
        };

        owner = container;
    }

    Ok(active)
}

/// Returns the normalized constraints that hold in the surface of a declaration.
pub(super) fn declared_constraints<C>(
    context: &C,
    declaration: AnySymbolId,
    diagnostics: &mut DiagnosticBag,
    normalizer: &mut crate::TypeNormalizer<'_, C>,
) -> CheckerQueryResult<BTreeSet<CheckedConstraintKind>, C::UpstreamError>
where
    C: CheckerRequestContext
        + CheckerSemanticQueryProvider<GenericConstraintsQuery>
        + CheckerSemanticQueryProvider<GenericTypeConstraintsQuery>
        + ?Sized,
{
    let mut active = surrounding_constraints(context, declaration, diagnostics, normalizer, |_| {
        Ok(DiagnosticResult::without_diagnostics(crate::GenericConstraintScope::Complete))
    })?;

    let (placed, reported) = context.declaration_placement_constraints(declaration)?.into_parts();

    diagnostics.extend(reported);

    for constraint in placed {
        active.insert(normalizer.normalize_constraint(constraint)?.kind());
    }

    diagnostics.extend(normalizer.take_diagnostics());

    Ok(active)
}
