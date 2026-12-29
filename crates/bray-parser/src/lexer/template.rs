use std::ops::Range;

use bray_diagnostics::DiagnosticBag;
use bray_source::{SourceSnapshot, TextRange, TextSize};
use bray_syntax::{MULTILINE_STRING_QUOTES, MultilineStringLayout, SharedTexts, SyntaxKind, SyntaxToken};

use super::diagnostic;
use super::literal::{LiteralTextForm, scan_literal_text, string_ends_on_its_line};
use super::scanner::{LexerScanMode, scan_token_at};
use super::text::{text_size_from_usize, text_size_to_usize, token_text};

/// Reads the tokens of a source in order and tells the text of a template literal from the code of its values.
#[derive(Default)]
pub(super) struct TemplateScanner {
    /// The template literals around the current position, the innermost one last.
    open: Vec<OpenTemplate>,
    /// Where the line or the source ended before the last literal that has no end. The literals around it end there too.
    unterminated_at: Option<TextSize>,
}

struct OpenTemplate {
    /// Where the prefix stands.
    start: TextSize,
    /// The offset behind the opening quotes.
    content_start: usize,
    quotes: &'static str,
    /// Where each value stands, measured from the opening quotes, braces included.
    values: Vec<Range<usize>>,
    /// How many braces are open within the current value, or `None` in the text.
    open_braces: Option<usize>,
}

impl OpenTemplate {
    fn is_multiline(&self) -> bool {
        self.quotes == MULTILINE_STRING_QUOTES
    }

    /// Whether quotes in the code of a value end the literal instead of starting another one.
    ///
    /// Then they have no other end on their line, or the line goes on behind three of them.
    fn closes_at(&self, snapshot: &SourceSnapshot, start: TextSize) -> bool {
        let index = text_size_to_usize(start);

        let Some(rest) = snapshot.text()[index..].strip_prefix(self.quotes) else {
            return false;
        };

        if self.is_multiline() {
            !rest.lines().next().unwrap_or_default().trim_matches([' ', '\t']).is_empty()
        } else {
            !string_ends_on_its_line(snapshot, index)
        }
    }

    fn close_value(&mut self, end: TextSize) {
        let value = self.values.last_mut().expect("the braces of a value are open");

        value.end = text_size_to_usize(end) - self.content_start;

        self.open_braces = None;
    }
}

impl TemplateScanner {
    /// Scans the token at `start` with its trivia.
    ///
    /// A literal that doesn't end on its line, or before the end of the source, ends with a missing token.
    pub(super) fn scan_token(
        &mut self,
        snapshot: &SourceSnapshot,
        start: TextSize,
        texts: &mut SharedTexts,
        diagnostics: &mut DiagnosticBag,
    ) -> SyntaxToken {
        let Some(template) = self.open.last() else {
            let token = scan_token_at(snapshot, start, LexerScanMode::Normal, texts, diagnostics);

            self.follow(snapshot, &token);

            return token;
        };

        let Some(open_braces) = template.open_braces else {
            return self.scan_text(snapshot, start, texts, diagnostics);
        };

        let mode = if open_braces == 0 {
            LexerScanMode::TemplateValue
        } else {
            LexerScanMode::Normal
        };

        // What is wrong with the token counts only when it belongs to the value.
        let mut found = DiagnosticBag::new();
        let token = scan_token_at(snapshot, start, mode, texts, &mut found);

        let line = TextRange::new(template.start, token.range().end());

        if token.is_end_of_file() || !template.is_multiline() && token_text(snapshot, line).contains('\n') {
            return self.end_unterminated(snapshot, start, diagnostics);
        }

        // The quotes end the literal even though the brace of the value is missing.
        if template.closes_at(snapshot, token.start()) {
            return self.scan_end(snapshot, start, texts, diagnostics);
        }

        diagnostics.add_range(found);

        self.follow(snapshot, &token);

        token
    }

    /// Keeps track of the literals and braces that a token of the code opens or closes.
    fn follow(&mut self, snapshot: &SourceSnapshot, token: &SyntaxToken) {
        if token.kind() == SyntaxKind::TemplateStartToken {
            self.open.push(OpenTemplate {
                start: token.start(),
                content_start: text_size_to_usize(token.range().end()),
                quotes: if token.text().ends_with(MULTILINE_STRING_QUOTES) {
                    MULTILINE_STRING_QUOTES
                } else {
                    "\""
                },
                values: Vec::new(),
                open_braces: None,
            });

            return;
        }

        let Some(template) = self.open.last_mut() else {
            return;
        };

        let Some(open_braces) = &mut template.open_braces else {
            unreachable!(
                "only the code of a value of {:?} has tokens like {token:?}",
                snapshot.source_id()
            );
        };

        match token.kind() {
            SyntaxKind::OpenBraceToken => *open_braces += 1,
            SyntaxKind::CloseBraceToken if *open_braces > 0 => *open_braces -= 1,
            SyntaxKind::CloseBraceToken => template.close_value(token.range().end()),
            _ => {}
        }
    }

    /// Scans the next token in the text of the innermost literal.
    fn scan_text(
        &mut self,
        snapshot: &SourceSnapshot,
        start: TextSize,
        texts: &mut SharedTexts,
        diagnostics: &mut DiagnosticBag,
    ) -> SyntaxToken {
        let template = self.open.last_mut().expect("text belongs to an open literal");
        let index = text_size_to_usize(start);
        let rest = &snapshot.bytes()[index..];

        if rest.starts_with(template.quotes.as_bytes()) {
            return self.scan_end(snapshot, start, texts, diagnostics);
        }

        if rest.starts_with(b"{") && !rest.starts_with(b"{{") {
            template
                .values
                .push(index - template.content_start..index - template.content_start);

            template.open_braces = Some(0);

            return scan_token_at(snapshot, start, LexerScanMode::Normal, texts, diagnostics);
        }

        let form = if template.is_multiline() {
            LiteralTextForm::MultilineTemplate
        } else {
            LiteralTextForm::Template
        };

        let text = scan_literal_text(snapshot, index, form, diagnostics);

        if text.end == index {
            return self.end_unterminated(snapshot, start, diagnostics);
        }

        let kind = if text.is_valid {
            SyntaxKind::TemplateTextToken
        } else {
            SyntaxKind::InvalidToken
        };

        let range = TextRange::new(start, text_size_from_usize(text.end));

        SyntaxToken::new(kind, start, token_text(snapshot, range), texts)
    }

    /// Ends the innermost literal at its closing quotes.
    fn scan_end(
        &mut self,
        snapshot: &SourceSnapshot,
        start: TextSize,
        texts: &mut SharedTexts,
        diagnostics: &mut DiagnosticBag,
    ) -> SyntaxToken {
        let template = self.open.pop().expect("closing quotes belong to an open literal");

        let mode = LexerScanMode::TemplateEnd { quotes: template.quotes };
        let token = scan_token_at(snapshot, start, mode, texts, diagnostics);

        // A value without its end hides where the lines of the text are.
        if template.is_multiline() && template.open_braces.is_none() {
            let content = &snapshot.text()[template.content_start..text_size_to_usize(token.start())];

            if let Err(error) = MultilineStringLayout::new(content, &template.values) {
                diagnostics.add(diagnostic::multiline_string_layout(snapshot, template.content_start, &error));
            }
        }

        token
    }

    /// Ends the innermost literal where its line or the source ends.
    fn end_unterminated(
        &mut self,
        snapshot: &SourceSnapshot,
        start: TextSize,
        diagnostics: &mut DiagnosticBag,
    ) -> SyntaxToken {
        let template = self.open.pop().expect("only an open literal can lack its end");
        let rest = &snapshot.text()[text_size_to_usize(template.start)..];

        let length = if template.is_multiline() {
            rest.len()
        } else {
            rest.find(['\r', '\n']).unwrap_or(rest.len())
        };

        let end = text_size_from_usize(text_size_to_usize(template.start) + length);

        if self.unterminated_at != Some(end) {
            let range = TextRange::new(template.start, end);

            diagnostics.add(diagnostic::unterminated_string_literal(snapshot, range, template.quotes));

            self.unterminated_at = Some(end);
        }

        SyntaxToken::missing(SyntaxKind::TemplateEndToken, start)
    }
}
