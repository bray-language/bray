use bray_checker::CheckerRequestContext;
use bray_diagnostics::{DiagnosticArg, DiagnosticBag, DiagnosticKind, DiagnosticLabelKind};
use bray_symbols::SymbolOrigin;
use bray_syntax::{SyntaxKind, TraitCallableMemberDeclarationSyntax};

use super::super::Compilation;
use super::super::diagnostics::labeled_source_diagnostic;
use crate::fact::{CancellationToken, FactQueryError};

/// Reports every extern member of a trait that isn't an operation that the language provides.
pub(super) fn validate_extern_members(
    compilation: &Compilation,
    cancellation: &CancellationToken,
    diagnostics: &mut DiagnosticBag,
) -> Result<(), FactQueryError> {
    let checker = compilation.checker_context(cancellation)?;

    for member in compilation
        .symbol_graph()?
        .trait_callable_members()
        .iter()
        .filter(|member| member.origin() == SymbolOrigin::Source)
    {
        cancellation.check()?;

        let Some(anchor) = member.syntax_anchor() else {
            continue;
        };

        let is_extern = anchor
            .find_descendant::<TraitCallableMemberDeclarationSyntax>(|anchor| compilation.syntax(anchor))
            .is_some_and(|syntax| syntax.trait_callable_member_modifiers().extern_token().is_some());

        if is_extern
            && checker
                .implementation_hook(member.id().into())
                .map_err(FactQueryError::from)?
                .is_none()
        {
            diagnostics.add(
                labeled_source_diagnostic(
                    anchor,
                    DiagnosticKind::DeclarationInvalidModifier,
                    DiagnosticLabelKind::InvalidDeclaration,
                )
                .with_arg(DiagnosticArg::modifier_kind(SyntaxKind::ExternKeyword)),
            );
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use bray_diagnostics::DiagnosticKind;

    #[test]
    fn a_program_cannot_declare_an_extern_method_of_a_trait() {
        let compilation = crate::test_support::compilation(
            r#"
            module app;

            trait Integer
            {
                extern func wrapping_add(pos rhs: Self) -> Self;

                extern func with_body() -> bool { return true; }
            }
            "#,
        );

        let diagnostics = compilation.check_diagnostics();

        assert_eq!(diagnostics.by_kind(DiagnosticKind::DeclarationInvalidModifier).count(), 2);
        assert_eq!(diagnostics.by_kind(DiagnosticKind::DeclarationBodyNotAllowed).count(), 1);
    }
}
