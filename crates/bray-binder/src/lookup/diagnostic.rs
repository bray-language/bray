use bray_diagnostics::{
    Diagnostic, DiagnosticArg, DiagnosticArgName, DiagnosticKind, DiagnosticLabel, DiagnosticLabelKind, DiagnosticName,
    DiagnosticNameKind, DiagnosticNote, DiagnosticNoteKind, DiagnosticRelatedLocation, DiagnosticRelatedLocationKind,
    DiagnosticSnippet, SeverityKind,
};
use bray_source::{SourceSnapshot, SourceSpan, TextRange};
use bray_symbols::{MemberLookupResult, SymbolName};
use bray_syntax::{PathSyntax, SourceSyntaxNode};

use super::binding::NameLookupResult;
use super::category::ResolvedName;
use crate::{BindingQueryContext, binder::Binder};

/// A name that code uses, with where diagnostics find its spelling and its position.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum NameReference {
    /// A name or a path that the user wrote in Bray source.
    Source {
        source: SourceSnapshot,
        spelling: TextRange,
        /// The range that a diagnostic points at.
        position: TextRange,
    },
    /// The declared name of a symbol that the reference reached.
    Declared {
        name: SymbolName,
        span: SourceSpan,
    },
}

impl NameReference {
    pub(crate) fn new(source: &SourceSnapshot, range: TextRange) -> Self {
        Self::Source {
            // A reference shares the immutable source.
            source: source.clone(),
            spelling: range,
            position: range,
        }
    }

    /// Creates a reference whose diagnostic names the declared symbol, anchored at `span`.
    pub(crate) fn declared(name: &SymbolName, span: SourceSpan) -> Self {
        // A reference shares the text of the name.
        Self::Declared { name: name.clone(), span }
    }

    pub(crate) fn from_path(path: &PathSyntax, range: TextRange) -> Self {
        let spelling = path
            .identifier_tokens()
            .map(|token| token.range())
            .reduce(TextRange::cover)
            .unwrap_or(range);

        Self::Source {
            // A reference shares the immutable source.
            source: path.source().clone(),
            spelling,
            position: range,
        }
    }

    /// Joins consecutive path references into one reference anchored at the first.
    pub(crate) fn joined(references: &[Self]) -> Option<Self> {
        let (first, last) = (references.first()?, references.last()?);

        let (Self::Source { source, spelling, position }, Self::Source { spelling: last, .. }) = (first, last) else {
            panic!("path references always come from Bray source");
        };

        Some(Self::Source {
            // The joined reference shares the immutable source.
            source: source.clone(),
            spelling: spelling.cover(*last),
            position: *position,
        })
    }

    fn spelling_arg(&self) -> DiagnosticArg {
        match self {
            Self::Source { source, spelling, .. } => DiagnosticArg::spelling(
                DiagnosticArgName::ReferencedName,
                DiagnosticSnippet::from_source(source, *spelling),
            ),
            Self::Declared { name, .. } => DiagnosticArg::referenced_name(DiagnosticName::of(name)),
        }
    }

    pub(crate) fn text(&self) -> &str {
        match self {
            Self::Source { source, spelling, .. } => source
                .text_slice(*spelling)
                .unwrap_or_else(|| panic!("a name covers text of its source, not {spelling:?}")),
            Self::Declared { name, .. } => name.as_str(),
        }
    }

    pub(crate) fn span(&self) -> SourceSpan {
        match self {
            Self::Source { source, position, .. } => source.span(*position),
            Self::Declared { span, .. } => *span,
        }
    }
}

pub(super) fn report_lookup_result<C, T>(
    binder: &mut Binder<'_, C>,
    reference: &NameReference,
    expected: DiagnosticNameKind,
    result: &NameLookupResult<T>,
) where
    C: BindingQueryContext + ?Sized,
{
    if let Some(diagnostic) = lookup_diagnostic(reference, expected, result) {
        binder.add_diagnostic(diagnostic);
    }
}

pub(crate) fn lookup_diagnostic<T, C>(
    reference: &NameReference,
    expected: DiagnosticNameKind,
    result: &MemberLookupResult<T, C>,
) -> Option<Diagnostic> {
    let kind = match result {
        MemberLookupResult::Found(_) => return None,
        MemberLookupResult::NotFound => DiagnosticKind::BindingUnresolvedName,
        MemberLookupResult::UndeclaredDependency => DiagnosticKind::BindingUndeclaredDependency,
        MemberLookupResult::WrongKind(_) => DiagnosticKind::BindingWrongNameKind,
        MemberLookupResult::Ambiguous(_) => DiagnosticKind::BindingAmbiguousName,
        MemberLookupResult::Inaccessible(_) => DiagnosticKind::BindingInaccessibleName,
        MemberLookupResult::Malformed(candidates) if candidates.is_empty() => return None,
        MemberLookupResult::Malformed(_) => DiagnosticKind::BindingMalformedName,
    };

    let mut diagnostic = name_diagnostic(reference, kind);

    if kind == DiagnosticKind::BindingUndeclaredDependency {
        diagnostic = diagnostic.with_note(DiagnosticNote::new(DiagnosticNoteKind::ModuleDependencyRequiresUsing));
    }

    if kind == DiagnosticKind::BindingAmbiguousName {
        diagnostic = diagnostic.with_note(DiagnosticNote::new(DiagnosticNoteKind::NameByFullPath));
    }

    if kind == DiagnosticKind::BindingWrongNameKind {
        diagnostic = diagnostic.with_arg(DiagnosticArg::expected_name_kind(expected));
    }

    Some(diagnostic)
}

/// Reports a name that nothing has.
pub(crate) fn unresolved_name(reference: &NameReference) -> Diagnostic {
    name_diagnostic(reference, DiagnosticKind::BindingUnresolvedName)
}

/// Reports a parameter or a local that a constant expression names, with the place that declares it. `self` has none.
pub(crate) fn runtime_value_diagnostic(reference: &NameReference, declaration: Option<SourceSpan>) -> Diagnostic {
    let diagnostic = name_diagnostic(reference, DiagnosticKind::BindingRuntimeValueInConstant)
        .with_note(DiagnosticNote::new(DiagnosticNoteKind::ConstantReadsOnlyConstants));

    match declaration {
        Some(span) => diagnostic.with_related_location(DiagnosticRelatedLocation::new(
            DiagnosticRelatedLocationKind::FirstDeclaration,
            span,
        )),
        None => diagnostic,
    }
}

fn name_diagnostic(reference: &NameReference, kind: DiagnosticKind) -> Diagnostic {
    Diagnostic::new(kind, SeverityKind::Error)
        .with_primary_span(reference.span())
        .with_label(DiagnosticLabel::primary(DiagnosticLabelKind::NameReference, reference.span()))
        .with_arg(reference.spelling_arg())
}

pub(super) fn malformed_lookup<T>() -> NameLookupResult<T> {
    MemberLookupResult::Malformed(Box::<[ResolvedName]>::default())
}
