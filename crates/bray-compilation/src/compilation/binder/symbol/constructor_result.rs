use bray_compiler_known::RepresentationRole;
use bray_declarations::SyntaxAnchor;
use bray_diagnostics::{
    Diagnostic, DiagnosticArg, DiagnosticArgName, DiagnosticKind, DiagnosticLabelKind, DiagnosticSnippet,
};
use bray_symbols::{
    GenericArgument, GenericArgumentTemplate, NamedTypeSymbolId, TypeData, TypeExpressionTemplate, TypeId,
    UnionSymbolId,
};
use bray_syntax::{SourceSyntaxNode, TypeExpressionSyntax};

use super::super::context::CompilationBindingContext;
use crate::compilation::diagnostics::labeled_source_diagnostic;

/// Reports the declared result of a constructor when it is neither `Self` nor a nullable or `Result` that carries it.
pub(super) fn constructor_result_error(
    context: &CompilationBindingContext<'_>,
    result: &TypeExpressionTemplate,
    syntax: Option<&TypeExpressionSyntax>,
) -> Option<Diagnostic> {
    // The parser reports a missing result clause.
    let syntax = syntax?;

    // `Self` holds no constant expression, so it is always a resolved type.
    let constructed = match result {
        TypeExpressionTemplate::Resolved(ty) => Some(constructed_type(context, *ty)),
        TypeExpressionTemplate::Named { definition, arguments, .. } if is_result(context, *definition) => arguments
            .first()
            .and_then(GenericArgumentTemplate::resolved_argument)
            .and_then(type_argument),
        _ => None,
    };

    // A type that didn't bind has its own error.
    if constructed.is_some_and(|ty| {
        matches!(
            context.semantic_values.type_data(ty),
            TypeData::ContextualSelf(_) | TypeData::Error
        )
    }) {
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

/// Returns the type inside a nullable or `Result`, or the type itself.
fn constructed_type(context: &CompilationBindingContext<'_>, result: TypeId) -> TypeId {
    let values = context.semantic_values;

    match values.type_data(result) {
        TypeData::Nullable(value) => *value,
        TypeData::Named { definition, substitution } if is_result(context, *definition) => values
            .generic_substitution_data(*substitution)
            .bindings()
            .first()
            .and_then(|success| type_argument(success.argument()))
            .unwrap_or_else(|| panic!("`Result` has a success type: {result:?}")),
        _ => result,
    }
}

fn is_result(context: &CompilationBindingContext<'_>, definition: NamedTypeSymbolId) -> bool {
    context
        .compilation()
        .available_compiler_known_symbols()
        .representation_symbol::<UnionSymbolId>(RepresentationRole::Result)
        .is_some_and(|result| definition == NamedTypeSymbolId::Union(result))
}

const fn type_argument(argument: GenericArgument) -> Option<TypeId> {
    match argument {
        GenericArgument::Type(ty) => Some(ty),
        GenericArgument::Constant(_) => None,
    }
}
