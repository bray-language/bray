use bray_diagnostics::{Diagnostic, DiagnosticBag, DiagnosticNote, DiagnosticNoteKind};
use bray_source::{SourceSnapshot, TextRange, TextSize};
use bray_syntax::{SharedTexts, SyntaxKind, SyntaxToken};

use crate::diagnostic;

use super::text::token_text;

/// How a word or an operator of another language reads in Bray.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ForeignToken {
    /// One name that stands for a token of this kind.
    Word(SyntaxKind),
    /// Two tokens without a space between them that stand for one of this kind.
    Operator(SyntaxKind),
    /// One name that stands for `else if`.
    ElseIf,
}

/// Replaces the words and operators of other languages by the tokens that Bray has for them, and reports each.
///
/// No two names follow each other in Bray, so a name such as `var` or `and` beside another one is never a Bray name. The
/// new tokens keep their text. The rest of the source reads as if it had the Bray spelling, so one word gives one error.
pub(super) fn read_foreign_tokens(
    snapshot: &SourceSnapshot,
    tokens: Vec<SyntaxToken>,
    diagnostics: DiagnosticBag,
) -> (Vec<SyntaxToken>, DiagnosticBag) {
    let Some(first) = (0..tokens.len()).find(|index| foreign_token(&tokens, *index).is_some()) else {
        return (tokens, diagnostics);
    };

    let mut texts = SharedTexts::default();
    let mut errors = Vec::from_iter(diagnostics);
    let mut read = tokens[..first].to_vec();
    let mut index = first;

    while let Some(token) = tokens.get(index) {
        let foreign = foreign_token(&tokens, index);

        index += 1;

        match foreign {
            None => read.push(token.clone()),
            Some(ForeignToken::Word(kind)) => {
                errors.push(diagnostic::foreign_token(snapshot, token.range(), kind));
                read.push(token.clone().with_kind(kind));
            }
            Some(ForeignToken::Operator(kind)) => {
                let last = &tokens[index];
                let range = token.range().cover(last.range());

                index += 1;

                // One error covers a path with several separators.
                if !continues_path(&read) {
                    errors.push(operator_error(snapshot, range, kind, &read));
                }

                let leading = token.leading_trivia().map(|trivia| (trivia.kind(), trivia.text()));
                let trailing = last.trailing_trivia().map(|trivia| (trivia.kind(), trivia.text()));

                let operator = new_token(snapshot, kind, range, &mut texts)
                    .with_leading_trivia(leading)
                    .with_trailing_trivia(trailing);

                read.push(operator);
            }
            Some(ForeignToken::ElseIf) => {
                let range = token.range();
                let middle = TextSize::new(range.end().bytes() - 2);

                let (before, after) = (TextRange::new(range.start(), middle), TextRange::new(middle, range.end()));

                errors.push(diagnostic::foreign_form(
                    snapshot,
                    range,
                    DiagnosticNote::new(DiagnosticNoteKind::WriteElseIf),
                ));

                let leading = token.leading_trivia().map(|trivia| (trivia.kind(), trivia.text()));
                let trailing = token.trailing_trivia().map(|trivia| (trivia.kind(), trivia.text()));

                read.push(
                    new_token(snapshot, SyntaxKind::ElseKeyword, before, &mut texts).with_leading_trivia(leading),
                );

                read.push(new_token(snapshot, SyntaxKind::IfKeyword, after, &mut texts).with_trailing_trivia(trailing));
            }
        }
    }

    errors.sort_by_key(|error| error.primary_span().map(|span| span.resolve(snapshot).range().start()));

    (read, errors.into_iter().collect())
}

fn foreign_token(tokens: &[SyntaxToken], index: usize) -> Option<ForeignToken> {
    let token = &tokens[index];
    let next = tokens.get(index + 1)?;

    if token.kind() != SyntaxKind::IdentifierToken {
        return foreign_operator(token, next).map(ForeignToken::Operator);
    }

    let previous = index.checked_sub(1).map(|index| tokens[index].kind());

    let follows_operand = previous.is_some_and(ends_operand);
    let controls_block = || starts_operand(next.kind()) || parenthesized_before_block(&tokens[index + 1..]);

    match token.text() {
        "and" if follows_operand => Some(ForeignToken::Word(SyntaxKind::AmpersandAmpersandToken)),
        "or" if follows_operand => Some(ForeignToken::Word(SyntaxKind::PipePipeToken)),
        "not" if starts_operand(next.kind()) => Some(ForeignToken::Word(SyntaxKind::BangToken)),
        "elif" | "elsif" | "elseif" if previous == Some(SyntaxKind::CloseBraceToken) && controls_block() => {
            Some(ForeignToken::ElseIf)
        }
        "switch" if controls_block() => Some(ForeignToken::Word(SyntaxKind::MatchKeyword)),
        name => foreign_keyword(name, next.kind()).map(ForeignToken::Word),
    }
}

/// Returns the keyword that Bray has for a word at the start of a declaration.
fn foreign_keyword(name: &str, next: SyntaxKind) -> Option<SyntaxKind> {
    let names_follow = next == SyntaxKind::IdentifierToken;

    match name {
        "pub" if names_follow || starts_declaration(next) => Some(SyntaxKind::PublicKeyword),
        "private" | "protected" if names_follow || starts_declaration(next) => Some(SyntaxKind::InternalKeyword),
        "unsafe" if names_follow || starts_declaration(next) => Some(SyntaxKind::TrustedKeyword),
        "var" | "val" | "auto" if names_follow || next == SyntaxKind::MutKeyword => Some(SyntaxKind::LetKeyword),
        "fn" | "fun" | "def" | "function" if names_follow => Some(SyntaxKind::FuncKeyword),
        "class" | "record" if names_follow => Some(SyntaxKind::StructKeyword),
        "enum" if names_follow => Some(SyntaxKind::UnionKeyword),
        "interface" | "protocol" if names_follow => Some(SyntaxKind::TraitKeyword),
        "import" | "use" if names_follow => Some(SyntaxKind::UsingKeyword),
        "package" | "namespace" if names_follow => Some(SyntaxKind::ModuleKeyword),
        "foreach" if names_follow => Some(SyntaxKind::ForKeyword),
        _ => None,
    }
}

fn foreign_operator(token: &SyntaxToken, next: &SyntaxToken) -> Option<SyntaxKind> {
    let kind = match (token.kind(), next.kind()) {
        (SyntaxKind::ColonToken, SyntaxKind::ColonToken) => SyntaxKind::DotToken,
        (SyntaxKind::ColonToken, SyntaxKind::EqualsToken) => SyntaxKind::EqualsToken,
        (SyntaxKind::DotDotToken, SyntaxKind::EqualsToken) => SyntaxKind::DotDotToken,
        (SyntaxKind::EqualsEqualsToken, SyntaxKind::EqualsToken) => SyntaxKind::EqualsEqualsToken,
        (SyntaxKind::BangEqualsToken, SyntaxKind::EqualsToken) => SyntaxKind::BangEqualsToken,
        _ => return None,
    };

    (token.range().end() == next.range().start()).then_some(kind)
}

/// Whether the tokens start with parentheses that a block follows, which a call never has after it.
fn parenthesized_before_block(tokens: &[SyntaxToken]) -> bool {
    let mut depth = 0usize;

    for (index, token) in tokens.iter().enumerate() {
        match token.kind() {
            SyntaxKind::OpenParenToken => depth += 1,
            SyntaxKind::CloseParenToken if depth > 1 => depth -= 1,
            SyntaxKind::CloseParenToken => {
                return depth == 1 && tokens[index + 1].kind() == SyntaxKind::OpenBraceToken;
            }
            SyntaxKind::SemicolonToken | SyntaxKind::EndOfFileToken => return false,
            _ if depth == 0 => return false,
            _ => {}
        }
    }

    false
}

fn starts_operand(kind: SyntaxKind) -> bool {
    matches!(
        kind,
        SyntaxKind::IdentifierToken | SyntaxKind::SelfValueKeyword | SyntaxKind::TrueKeyword | SyntaxKind::FalseKeyword
    )
}

fn ends_operand(kind: SyntaxKind) -> bool {
    kind.is_literal()
        || starts_operand(kind)
        || matches!(kind, SyntaxKind::CloseParenToken | SyntaxKind::CloseBracketToken)
}

fn starts_declaration(kind: SyntaxKind) -> bool {
    matches!(
        kind,
        SyntaxKind::FuncKeyword
            | SyntaxKind::AsyncKeyword
            | SyntaxKind::StaticKeyword
            | SyntaxKind::ConstKeyword
            | SyntaxKind::MutKeyword
            | SyntaxKind::ConsumeKeyword
            | SyntaxKind::ConstructKeyword
            | SyntaxKind::StructKeyword
            | SyntaxKind::UnionKeyword
            | SyntaxKind::TraitKeyword
            | SyntaxKind::TrustedKeyword
    )
}

fn continues_path(read: &[SyntaxToken]) -> bool {
    matches!(read, [.., separator, _] if separator.text() == "::")
}

/// Returns the error about an operator after the tokens in `read`.
fn operator_error(snapshot: &SourceSnapshot, range: TextRange, kind: SyntaxKind, read: &[SyntaxToken]) -> Diagnostic {
    let note = match kind {
        SyntaxKind::DotDotToken => DiagnosticNoteKind::WriteRangeBeforeEnd,
        SyntaxKind::EqualsToken if ends_with_statement_name(read) => DiagnosticNoteKind::WriteLet,
        _ => return diagnostic::foreign_token(snapshot, range, kind),
    };

    diagnostic::foreign_form(snapshot, range, DiagnosticNote::new(note))
}

/// Whether the last token is a name that starts a statement.
fn ends_with_statement_name(read: &[SyntaxToken]) -> bool {
    matches!(read, [.., before, _] if matches!(
        before.kind(),
        SyntaxKind::OpenBraceToken | SyntaxKind::CloseBraceToken | SyntaxKind::SemicolonToken
    ))
}

fn new_token(snapshot: &SourceSnapshot, kind: SyntaxKind, range: TextRange, texts: &mut SharedTexts) -> SyntaxToken {
    SyntaxToken::new(kind, range.start(), token_text(snapshot, range), texts)
}
