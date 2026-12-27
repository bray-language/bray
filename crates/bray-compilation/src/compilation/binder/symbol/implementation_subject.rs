use bray_binder::BindingQueryContext;
use bray_declarations::SyntaxAnchor;
use bray_diagnostics::{
    Diagnostic, DiagnosticArg, DiagnosticArgName, DiagnosticKind, DiagnosticLabelKind, DiagnosticNote,
    DiagnosticNoteKind, DiagnosticResult, DiagnosticSnippet,
};
use bray_symbols::{
    ImplementationSubjectQuery, ImplementationSubjectTemplate, ImplementationSymbolId, NamedTypeSymbolId,
    SymbolQueryRequest, TypeData, TypeExpressionTemplate,
};
use bray_syntax::{ImplementationSubjectSyntax, SourceSyntaxNode};

use super::super::context::CompilationBindingContext;
use super::binding::CompilationSymbolQueryEvaluator;
use super::cache::CompilationSymbolSemantics;
use super::environment::type_binder;
use super::surface::declaration_child;
use crate::compilation::binder::BindingQueryResult;
use crate::compilation::diagnostics::labeled_source_diagnostic;
use crate::fact::SymbolQueryCache;

impl CompilationSymbolQueryEvaluator<ImplementationSubjectQuery> for CompilationSymbolSemantics {
    fn cache(&self) -> &SymbolQueryCache<ImplementationSubjectQuery> {
        &self.implementation_subjects
    }

    fn bind(
        &self,
        context: &CompilationBindingContext<'_>,
        request: SymbolQueryRequest<ImplementationSubjectQuery>,
    ) -> BindingQueryResult<DiagnosticResult<ImplementationSubjectTemplate>> {
        let symbol = request.symbol();

        if let Some(address) = context.imported_semantic_address(symbol)? {
            let imported = super::imported::imported_implementation(context, address)?;

            return Ok(imported.map(|implementation| {
                ImplementationSubjectTemplate::new(TypeExpressionTemplate::Resolved(implementation.subject().ty()))
            }));
        }

        let syntax = declaration_child::<ImplementationSubjectSyntax>(context, symbol)?;
        let result = type_binder(context, symbol)?.bind_implementation_subject(&syntax)?;

        let result = match request.owner() {
            ImplementationSymbolId::Inherent(_) => check_inherent_subject(context, &syntax, result)?,
            _ => result,
        };

        Ok(result.map(ImplementationSubjectTemplate::new))
    }
}

/// Reports the subject of an implementation without a trait when it is no type that this package can add members to.
fn check_inherent_subject(
    context: &CompilationBindingContext<'_>,
    syntax: &ImplementationSubjectSyntax,
    subject: DiagnosticResult<TypeExpressionTemplate>,
) -> BindingQueryResult<DiagnosticResult<TypeExpressionTemplate>> {
    let values = context.semantic_values();

    let definition = match subject.value() {
        TypeExpressionTemplate::Named { definition, .. } => Some(*definition),
        TypeExpressionTemplate::Resolved(ty) | TypeExpressionTemplate::InherentTypeMember { ty, .. } => {
            match values.type_data(*ty) {
                TypeData::Error => return Ok(subject),
                TypeData::Named { definition, .. } => Some(*definition),
                // An unknown name in a header becomes a parameter, which only an implementation of a trait can apply to.
                TypeData::TypeParameter(_) => {
                    let (_, mut diagnostics) = subject.into_parts();

                    diagnostics.add(subject_diagnostic(syntax, DiagnosticKind::BindingUnresolvedName));

                    let error = values
                        .intern_type(TypeData::Error)
                        .expect("error type is a valid semantic value");

                    return Ok(DiagnosticResult::new(TypeExpressionTemplate::Resolved(error), diagnostics));
                }
                _ => None,
            }
        }
        _ => None,
    };

    if let Some(definition) = definition
        && accepts_members(context, definition)?
    {
        return Ok(subject);
    }

    let (subject, mut diagnostics) = subject.into_parts();

    diagnostics.add(
        subject_diagnostic(syntax, DiagnosticKind::CheckingForeignInherentImplementation)
            .with_note(DiagnosticNote::new(DiagnosticNoteKind::AddBehaviorOutsideType)),
    );

    Ok(DiagnosticResult::new(subject, diagnostics))
}

/// Whether this package can add members to a named type.
fn accepts_members(context: &CompilationBindingContext<'_>, definition: NamedTypeSymbolId) -> BindingQueryResult<bool> {
    let definition = definition.into_any();

    if context.imported_semantic_address(definition)?.is_some() {
        return Ok(false);
    }

    // The language assigns some built-in types, such as `string`, to its standard library. The specification lists them.
    Ok(context.symbols().declaration_syntax_anchor(definition).is_some()
        || context.compilation().package_source_authority().is_standard_library())
}

fn subject_diagnostic(syntax: &ImplementationSubjectSyntax, kind: DiagnosticKind) -> Diagnostic {
    labeled_source_diagnostic(SyntaxAnchor::from_node(syntax), kind, DiagnosticLabelKind::NameReference).with_arg(
        DiagnosticArg::spelling(
            DiagnosticArgName::ReferencedName,
            DiagnosticSnippet::from_source(syntax.source(), syntax.range()),
        ),
    )
}
