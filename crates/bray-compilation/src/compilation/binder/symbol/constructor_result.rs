use bray_compiler_known::RepresentationRole;
use bray_declarations::SyntaxAnchor;
use bray_diagnostics::{
    Diagnostic, DiagnosticArg, DiagnosticArgName, DiagnosticKind, DiagnosticLabelKind, DiagnosticSnippet,
};
use bray_symbols::{GenericArgument, TypeData, TypeId};
use bray_syntax::{SourceSyntaxNode, TypeExpressionSyntax};

use super::super::context::CompilationBindingContext;
use crate::compilation::diagnostics::labeled_source_diagnostic;

/// Reports the declared result of a constructor when it is neither `Self` nor a nullable or `Result` that carries it.
pub(super) fn constructor_result_error(
    context: &CompilationBindingContext<'_>,
    result: TypeId,
    syntax: Option<&TypeExpressionSyntax>,
) -> Option<Diagnostic> {
    // The parser reports a missing result clause.
    let syntax = syntax?;
    let values = context.semantic_values();

    let constructed = match values.type_data(result) {
        TypeData::Nullable(value) => *value,
        TypeData::Named { substitution, .. }
            if context
                .compilation()
                .available_compiler_known_symbols()
                .type_representation(values, result)
                == Some(RepresentationRole::Result) =>
        {
            let [success, _] = values.generic_substitution_data(*substitution).bindings() else {
                panic!("`Result` has a success type and an error type: {result:?}");
            };

            let GenericArgument::Type(success) = success.argument() else {
                panic!("the success type of `Result` is a type: {result:?}");
            };

            success
        }
        _ => result,
    };

    // A type that didn't bind has its own error.
    if matches!(values.type_data(constructed), TypeData::ContextualSelf(_) | TypeData::Error) {
        return None;
    }

    let diagnostic = labeled_source_diagnostic(
        SyntaxAnchor::from_node(syntax),
        DiagnosticKind::CheckingInvalidConstructorResult,
        DiagnosticLabelKind::NameReference,
    );

    Some(diagnostic.with_arg(DiagnosticArg::spelling(
        DiagnosticArgName::ReferencedName,
        DiagnosticSnippet::from_source(syntax.source(), syntax.range()),
    )))
}
