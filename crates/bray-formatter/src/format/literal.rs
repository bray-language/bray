use std::ops::Range;

use bray_source::{TextRange, TextSize};
use bray_syntax::{
    MULTILINE_STRING_QUOTES, SourceSyntaxNode, SyntaxKind, SyntaxNodeView, SyntaxToken, TemplateExpressionSyntax,
    TemplateValueSyntax, walk_syntax_node,
};

use super::context::PreviousToken;
use super::engine::Formatter;
use super::writer::FormatWriter;
use crate::FormatterRule;

/// A string or template literal over several lines.
pub(super) struct MultilineLiteral {
    /// What starts the literal, up to the end of its opening quotes.
    pub(super) opening: Box<str>,
    /// The text between the quotes.
    pub(super) content: Box<str>,
    /// Where the values of a template literal stand in the content, braces included.
    pub(super) values: Vec<Range<usize>>,
}

impl Formatter<'_> {
    /// Writes a token as the source spells it. The lines of a string literal move with the code around it.
    pub(super) fn write_token_text(&mut self, token: &SyntaxToken) {
        let content = (token.kind() == SyntaxKind::StringLiteralToken)
            .then(|| {
                token
                    .text()
                    .strip_prefix(MULTILINE_STRING_QUOTES)?
                    .strip_suffix(MULTILINE_STRING_QUOTES)
            })
            .flatten();

        match content {
            Some(content) => self.write_multiline_literal(MultilineLiteral {
                opening: MULTILINE_STRING_QUOTES.into(),
                content: content.into(),
                values: Vec::new(),
            }),
            None => self.writer.write(token.text()),
        }
    }

    /// Writes a template literal. Its text stays as it is, and its values get the layout of other expressions.
    pub(super) fn write_template(&mut self, node: SyntaxNodeView<'_>) {
        let template = node
            .cast::<TemplateExpressionSyntax>()
            .expect("a template expression has its own syntax");

        let start = template.template_start_token();
        let end = template.template_end_token();

        self.write_trivia(start.leading_trivia());
        self.prepare_token(SyntaxKind::TemplateStartToken, false, false, false);

        let mut content = String::new();
        let mut values = Vec::new();
        let mut text_start = start.range().end();

        for value in template.template_values() {
            content.push_str(source_text(&template, text_start, value.range().start()));

            let value_start = content.len();

            content.push_str(&self.formatted_value(&value));
            values.push(value_start..content.len());

            text_start = value.range().end();
        }

        content.push_str(source_text(&template, text_start, end.range().start()));

        if start.text().ends_with(MULTILINE_STRING_QUOTES) {
            self.write_multiline_literal(MultilineLiteral {
                opening: start.text().into(),
                content: content.into(),
                values,
            });
        } else {
            self.writer.write(&format!("{}{content}{}", start.text(), end.text()));
        }

        self.previous = PreviousToken {
            kind: Some(SyntaxKind::TemplateEndToken),
            ..PreviousToken::default()
        };

        self.write_trivia(end.trailing_trivia());
    }

    /// Returns a value of a template literal on one line, or as the source spells it when it needs several.
    fn formatted_value(&self, value: &TemplateValueSyntax) -> String {
        let mut formatter = Formatter::new("\n", false, self.configuration);

        // The text around the value decides how long the line is.
        formatter.writer = FormatWriter::new("\n", usize::MAX, false);
        formatter.nodes.push(SyntaxKind::TemplateValue);

        formatter.write_trivia(value.open_brace_token().trailing_trivia());

        walk_syntax_node(&value.expression(), |event| formatter.visit(event));

        for options in value.template_options() {
            walk_syntax_node(&options, |event| formatter.visit(event));
        }

        formatter.write_trivia(value.close_brace_token().leading_trivia());

        let text = formatter.finish();

        if text.contains(['\r', '\n']) {
            let range = value.range();

            source_text(value, range.start(), range.end()).to_owned()
        } else {
            format!("{{{text}}}")
        }
    }

    fn write_multiline_literal(&mut self, literal: MultilineLiteral) {
        if self.configuration.is_enabled(FormatterRule::Indentation) {
            self.writer.write_multiline_literal(literal);
        } else {
            let MultilineLiteral { opening, content, .. } = literal;

            self.writer.write(&format!("{opening}{content}{MULTILINE_STRING_QUOTES}"));
        }
    }
}

fn source_text(node: &impl SourceSyntaxNode, start: TextSize, end: TextSize) -> &str {
    node.source()
        .text_slice(TextRange::new(start, end))
        .expect("a token starts and ends at a character")
}
