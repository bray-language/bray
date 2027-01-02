use bray_diagnostics::DiagnosticBag;
use bray_source::{SourceSnapshot, TextSize};
use bray_syntax::{SharedTexts, SyntaxToken};

use super::foreign::read_foreign_tokens;
use super::template::TemplateScanner;

/// Result of lexing one source unit.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LexResult {
    tokens: Vec<SyntaxToken>,
    diagnostics: DiagnosticBag,
}

impl LexResult {
    fn new(tokens: Vec<SyntaxToken>, diagnostics: DiagnosticBag) -> Self {
        Self { tokens, diagnostics }
    }

    /// Returns lexed tokens in source order, including EOF.
    pub fn tokens(&self) -> &[SyntaxToken] {
        &self.tokens
    }

    /// Returns lexical diagnostics produced while scanning the source unit.
    pub const fn diagnostics(&self) -> &DiagnosticBag {
        &self.diagnostics
    }

    /// Consumes the result and returns tokens plus diagnostics.
    pub fn into_parts(self) -> (Vec<SyntaxToken>, DiagnosticBag) {
        (self.tokens, self.diagnostics)
    }
}

/// Lexes one source snapshot into a token stream and lexical diagnostics.
///
/// Words and operators of other languages come out as the tokens that Bray has for them, each with an error.
pub fn lex_source_unit(snapshot: &SourceSnapshot) -> LexResult {
    // A token with its trivia takes more than three bytes on average, so the list rarely has to move while it grows.
    let mut tokens = Vec::with_capacity(snapshot.bytes().len() / 3);
    let mut texts = SharedTexts::default();
    let mut templates = TemplateScanner::default();
    let mut diagnostics = DiagnosticBag::new();
    let mut offset = TextSize::ZERO;

    loop {
        let token = templates.scan_token(snapshot, offset, &mut texts, &mut diagnostics);
        let reached_end = token.is_end_of_file();

        offset = token.full_range().end();
        tokens.push(token);

        if reached_end {
            let (tokens, diagnostics) = read_foreign_tokens(snapshot, tokens, diagnostics);

            return LexResult::new(tokens, diagnostics);
        }
    }
}

#[cfg(test)]
mod tests {
    use bray_diagnostics::DiagnosticKind;
    use bray_source::{SourceId, SourceIdentity, SourceOrigin, SourceSnapshot, SourceVersion};
    use bray_syntax::SyntaxKind;

    use super::lex_source_unit;

    #[test]
    fn lex_source_unit_drains_tokens_through_eof() {
        let result = lex_source_unit(&snapshot("func main"));

        let kinds = result.tokens().iter().map(|token| token.kind()).collect::<Vec<_>>();

        assert_eq!(
            kinds,
            [
                SyntaxKind::FuncKeyword,
                SyntaxKind::IdentifierToken,
                SyntaxKind::EndOfFileToken
            ]
        );
    }

    #[test]
    fn lex_source_unit_returns_lexical_diagnostics() {
        let result = lex_source_unit(&snapshot("$"));

        assert_eq!(result.diagnostics().by_kind(DiagnosticKind::LexicalInvalidCharacter).count(), 1);
    }

    fn snapshot(text: &str) -> SourceSnapshot {
        match SourceSnapshot::new(
            SourceId::new(0),
            SourceIdentity::new(0),
            SourceOrigin::virtual_source("lexer-stream-test"),
            SourceVersion::new(0),
            text,
        ) {
            Ok(snapshot) => snapshot,
            Err(error) => panic!("test source should fit in TextSize: {error:?}"),
        }
    }
}
