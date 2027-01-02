use bray_diagnostics::{
    Diagnostic, DiagnosticArg, DiagnosticKind, DiagnosticLabel, DiagnosticLabelKind, DiagnosticNote,
    DiagnosticNoteKind, DiagnosticRelatedLocation, DiagnosticRelatedLocationKind, SeverityKind,
};
use bray_source::SourceSpan;
use bray_symbols::{MemberLookupResult, SymbolName};
use bray_syntax::{PathSyntax, SyntaxToken};

use crate::BindingQueryContext;
use crate::binder::Binder;
use crate::lookup::{PathBindingContext, ResolvedName, lookup_unqualified_name, visible_module_name};

pub(crate) fn symbol_name(token: &SyntaxToken) -> Option<SymbolName> {
    SymbolName::try_new(token.shared_text())
}

pub(super) fn is_bytes_type_path(path: &PathSyntax) -> bool {
    let mut tokens = path.identifier_tokens();

    let Some(token) = tokens.next() else {
        return false;
    };

    tokens.next().is_none() && token.text() == "bytes"
}

pub(super) fn name_is_available<C>(
    binder: &mut Binder<'_, C>,
    context: PathBindingContext,
    source: &bray_source::SourceSnapshot,
    token: &SyntaxToken,
) -> bool
where
    C: BindingQueryContext + ?Sized,
{
    let Some(name) = SymbolName::try_new(token.shared_text()) else {
        return false;
    };

    match name_conflict(binder, context, &name, source.span(token.range())) {
        Some(conflict) => {
            binder.add_diagnostic(conflict);

            false
        }
        None => true,
    }
}

/// Returns the error about a new name that another declaration has already.
pub(super) fn name_conflict<C>(
    binder: &Binder<'_, C>,
    context: PathBindingContext,
    name: &SymbolName,
    span: SourceSpan,
) -> Option<Diagnostic>
where
    C: BindingQueryContext + ?Sized,
{
    let lookup = lookup_unqualified_name(
        binder.unit(),
        binder.binding_context().symbols(),
        context.scope(),
        context.module(),
        name.as_str(),
        context.access(),
    );

    let prior_spans = match lookup {
        MemberLookupResult::NotFound => {
            let binding = binder.binding_context();

            vec![visible_module_name(binding.symbols(), binding.declarations(), context.module()?, name.as_str())?]
        }
        lookup => occupied_name_spans(binder, &lookup),
    };

    Some(name_already_defined(name, span, prior_spans))
}

pub(super) fn name_already_defined(
    name: &SymbolName,
    span: SourceSpan,
    prior_spans: impl IntoIterator<Item = SourceSpan>,
) -> Diagnostic {
    let mut diagnostic = Diagnostic::new(DiagnosticKind::BindingNameAlreadyDefined, SeverityKind::Error)
        .with_primary_span(span)
        .with_label(DiagnosticLabel::primary(DiagnosticLabelKind::NameDefinition, span))
        .with_arg(DiagnosticArg::referenced_name(bray_diagnostics::DiagnosticName::of(name)));

    let mut prior_spans = prior_spans.into_iter().filter(|prior| *prior != span).collect::<Vec<_>>();

    prior_spans.sort_unstable();
    prior_spans.dedup();

    if prior_spans.is_empty() {
        diagnostic = diagnostic.with_note(DiagnosticNote::new(DiagnosticNoteKind::NameBelongsOutsideFile));
    }

    for prior in prior_spans {
        diagnostic = diagnostic.with_related_location(DiagnosticRelatedLocation::new(
            DiagnosticRelatedLocationKind::FirstDeclaration,
            prior,
        ));
    }

    diagnostic
}

fn occupied_name_spans<C>(binder: &Binder<'_, C>, result: &MemberLookupResult<ResolvedName>) -> Vec<SourceSpan>
where
    C: BindingQueryContext + ?Sized,
{
    let candidates: &[ResolvedName] = match result {
        MemberLookupResult::Found(candidate) => std::slice::from_ref(candidate),
        MemberLookupResult::NotFound | MemberLookupResult::UndeclaredDependency => &[],
        MemberLookupResult::WrongKind(candidates)
        | MemberLookupResult::Ambiguous(candidates)
        | MemberLookupResult::Inaccessible(candidates)
        | MemberLookupResult::Malformed(candidates) => candidates,
    };

    let mut spans = candidates
        .iter()
        .filter_map(|candidate| resolved_name_span(binder, *candidate))
        .collect::<Vec<_>>();

    spans.sort_unstable();
    spans.dedup();

    spans
}

fn resolved_name_span<C>(binder: &Binder<'_, C>, name: ResolvedName) -> Option<SourceSpan>
where
    C: BindingQueryContext + ?Sized,
{
    let anchor = match name {
        ResolvedName::Local(symbol) => binder.unit().local_symbol_syntax_anchor(symbol),
        ResolvedName::Surface(symbol) => binder.binding_context().symbols().declaration_syntax_anchor(symbol)?,
    };

    Some(anchor.span())
}
