use bray_source::{TextRange, TextSize};

use crate::node::define_source_syntax_node;
use crate::{
    ArgumentSyntax, ExpressionSyntax, MULTILINE_STRING_QUOTES, MultilineStringLayout, SourceSyntaxNode, SyntaxKind,
};

define_source_syntax_node! {
    /// Template literal, such as `f"{name} has {count} files"`.
    pub struct TemplateExpressionSyntax {
        builder: TemplateExpressionSyntaxBuilder,
        kind: SyntaxKind::TemplateExpression,
        source_slot: "template_expression.source",
        node_name: "template expression",
        range_description: "template-expression",
        debug_name: "TemplateExpressionSyntax",
        builder_debug_name: "TemplateExpressionSyntaxBuilder",
        skipped_syntax: true,
        required_tokens: [
            {
                /// Returns the prefix with the opening quotes.
                template_start_token;
                /// Appends the prefix with the opening quotes.
                push_template_start_token;
                kind: SyntaxKind::TemplateStartToken;
                slot: "template_expression.template_start_token";
            },
            {
                /// Returns the closing quotes.
                template_end_token;
                /// Appends the closing quotes.
                push_template_end_token;
                kind: SyntaxKind::TemplateEndToken;
                slot: "template_expression.template_end_token";
            }
        ],
        optional_tokens: [
            {
                /// Returns the first piece of fixed text.
                template_text_token;
                /// Appends a piece of fixed text.
                push_template_text_token;
                kind: SyntaxKind::TemplateTextToken;
                slot: "template_expression.template_text_token";
            }
        ],
        required_children: [],
        repeated_children: [
            {
                /// Returns the values between the pieces of text in source order.
                template_values;
                /// Appends a value.
                push_template_value;
                ty: TemplateValueSyntax;
                kind: SyntaxKind::TemplateValue;
            }
        ],
    }
}

define_source_syntax_node! {
    /// Value of a template literal with its braces, such as `{price: precision = 2}`.
    pub struct TemplateValueSyntax {
        builder: TemplateValueSyntaxBuilder,
        kind: SyntaxKind::TemplateValue,
        source_slot: "template_value.source",
        node_name: "template value",
        range_description: "template-value",
        debug_name: "TemplateValueSyntax",
        builder_debug_name: "TemplateValueSyntaxBuilder",
        skipped_syntax: true,
        required_tokens: [
            {
                /// Returns the required opening brace token.
                open_brace_token;
                /// Appends the opening brace token.
                push_open_brace_token;
                kind: SyntaxKind::OpenBraceToken;
                slot: "template_value.open_brace_token";
            },
            {
                /// Returns the required closing brace token.
                close_brace_token;
                /// Appends the closing brace token.
                push_close_brace_token;
                kind: SyntaxKind::CloseBraceToken;
                slot: "template_value.close_brace_token";
            }
        ],
        optional_tokens: [],
        required_children: [
            {
                /// Returns the expression of the value.
                expression;
                /// Appends the expression of the value.
                push_expression;
                ty: ExpressionSyntax;
                kind: SyntaxKind::Expression;
            }
        ],
        repeated_children: [
            {
                /// Returns the formatting options, at most one list of them.
                template_options;
                /// Appends the formatting options.
                push_template_options;
                ty: TemplateOptionsSyntax;
                kind: SyntaxKind::TemplateOptions;
            }
        ],
    }
}

define_source_syntax_node! {
    /// Formatting options of a value in a template literal with the colon before them.
    pub struct TemplateOptionsSyntax {
        builder: TemplateOptionsSyntaxBuilder,
        kind: SyntaxKind::TemplateOptions,
        source_slot: "template_options.source",
        node_name: "template options",
        range_description: "template-options",
        debug_name: "TemplateOptionsSyntax",
        builder_debug_name: "TemplateOptionsSyntaxBuilder",
        skipped_syntax: true,
        required_tokens: [
            {
                /// Returns the required colon token.
                colon_token;
                /// Appends the colon token.
                push_colon_token;
                kind: SyntaxKind::ColonToken;
                slot: "template_options.colon_token";
            }
        ],
        optional_tokens: [
            {
                /// Returns the first comma separator token.
                comma_token;
                /// Appends a comma separator token.
                push_separator_token;
                kind: SyntaxKind::CommaToken;
                slot: "template_options.comma_token";
            }
        ],
        required_children: [],
        repeated_children: [
            {
                /// Returns the options in source order.
                arguments;
                /// Appends an option.
                push_argument;
                ty: ArgumentSyntax;
                kind: SyntaxKind::Argument;
            }
        ],
    }
}

impl crate::node::GreenSeparatedSyntaxNode for TemplateOptionsSyntax {}

/// The fixed text of a template literal.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TemplateTexts {
    ranges: Vec<TextRange>,
    indentation: usize,
}

impl TemplateTexts {
    /// Returns where the pieces of text before, between and after the values stand in the source. A piece can be empty.
    pub fn ranges(&self) -> &[TextRange] {
        &self.ranges
    }

    /// Returns how many bytes of indentation follow each line break within a piece and aren't part of the text.
    pub const fn indentation(&self) -> usize {
        self.indentation
    }
}

impl TemplateExpressionSyntax {
    /// Returns the fixed text, or `None` for a literal with a syntax error.
    pub fn texts(&self) -> Option<TemplateTexts> {
        if self.is_recovered() {
            return None;
        }

        let quotes = self.template_start_token();
        let content = TextRange::new(quotes.range().end(), self.template_end_token().start());

        let values = self.template_values().map(|value| value.range()).collect::<Vec<_>>();

        let (content, indentation) = if quotes.text().ends_with(MULTILINE_STRING_QUOTES) {
            let start = content.to_usize_range().expect("a source offset fits in usize").start;

            let values = values
                .iter()
                .map(|value| value.to_usize_range().expect("a source offset fits in usize"))
                .map(|value| value.start - start..value.end - start)
                .collect::<Vec<_>>();

            let text = self
                .source()
                .text_slice(content)
                .expect("a token starts and ends at a character");

            let layout = MultilineStringLayout::new(text, &values).ok()?;

            let position = |offset| TextSize::try_from(start + offset).expect("a source offset fits in TextSize");

            let content = match layout.lines() {
                [] => TextRange::empty(content.start()),
                [first, .., last] => TextRange::new(position(first.start), position(last.end)),
                [line] => TextRange::new(position(line.start), position(line.end)),
            };

            (content, layout.indentation())
        } else {
            (content, 0)
        };

        let starts = [content.start()].into_iter().chain(values.iter().map(|value| value.end()));
        let ends = values.iter().map(|value| value.start()).chain([content.end()]);

        let ranges = starts.zip(ends).map(|(start, end)| TextRange::new(start, end)).collect();

        Some(TemplateTexts { ranges, indentation })
    }
}
