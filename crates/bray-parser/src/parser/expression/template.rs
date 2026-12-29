use bray_diagnostics::DiagnosticNoteKind;
use bray_syntax::{
    ArgumentSyntax, PrimaryExpressionSyntax, SyntaxKind, SyntaxToken, TemplateExpressionSyntax, TemplateOptionsSyntax,
    TemplateOptionsSyntaxBuilder, TemplateValueSyntax,
};

use crate::cursor::RecoverySet;
use crate::parser::separated::{SeparatedListSpec, SeparatedListSyntaxSink, separated_list_recovery_kinds};
use crate::parser::state::Parser;

use super::grammar::{ARGUMENT_LIST_TERMINATORS, EXPRESSION_START_KINDS};

impl Parser {
    pub(in crate::parser::expression) fn parse_template_primary_expression(&mut self) -> PrimaryExpressionSyntax {
        let start = self.peek().full_range().start();

        let mut template = TemplateExpressionSyntax::builder(self.syntax_source(), start);
        let mut primary = PrimaryExpressionSyntax::builder(self.syntax_source(), start);

        template.push_template_start_token(self.expect(SyntaxKind::TemplateStartToken));

        loop {
            match self.peek().kind() {
                SyntaxKind::TemplateTextToken => template.push_template_text_token(self.consume()),
                SyntaxKind::OpenBraceToken => template.push_template_value(self.parse_template_value()),
                // The lexer reported what is wrong with the text.
                SyntaxKind::InvalidToken => self.recover_current_token(&mut template),
                _ => break,
            }
        }

        template.push_template_end_token(self.expect(SyntaxKind::TemplateEndToken));
        primary.push_template_expression(template.build());

        primary.build()
    }

    fn parse_template_value(&mut self) -> TemplateValueSyntax {
        let start = self.peek().full_range().start();
        let mut value = TemplateValueSyntax::builder(self.syntax_source(), start);

        value.push_open_brace_token(self.expect(SyntaxKind::OpenBraceToken));

        // A second brace starts neither a block nor a construction, so braces that were meant as text are found.
        if self.at_any(&[SyntaxKind::OpenBraceToken, SyntaxKind::CloseBraceToken]) {
            let expression = self.parse_with_syntax_note(DiagnosticNoteKind::EscapeTemplateBraces, |parser| {
                parser.parse_expression_until(&mut |_| true)
            });

            value.push_expression(expression);

            self.recover_until_balanced_close_brace_or_recovery_set(
                &mut value,
                RecoverySet::new(&[SyntaxKind::TemplateEndToken]),
            );
        } else {
            value.push_expression(self.parse_expression_until(&mut |parser| {
                parser.at_any(&[
                    SyntaxKind::ColonToken,
                    SyntaxKind::CloseBraceToken,
                    SyntaxKind::TemplateEndToken,
                ])
            }));
        }

        if self.at(SyntaxKind::ColonToken) {
            value.push_template_options(self.parse_template_options());
        }

        let mut close_brace = self.expect_template_value_end();

        if close_brace.is_missing() {
            self.recover_until_balanced_close_brace_or_recovery_set(
                &mut value,
                RecoverySet::new(&[SyntaxKind::TemplateEndToken]),
            );

            if self.at(SyntaxKind::CloseBraceToken) {
                close_brace = self.consume();
            }
        }

        value.push_close_brace_token(close_brace);

        value.build()
    }

    fn expect_template_value_end(&mut self) -> SyntaxToken {
        let next = self.peek();

        // The lexer reported that the literal has no end.
        if next.kind() == SyntaxKind::TemplateEndToken && next.is_missing() {
            return SyntaxToken::missing(SyntaxKind::CloseBraceToken, next.start());
        }

        self.expect(SyntaxKind::CloseBraceToken)
    }

    fn parse_template_options(&mut self) -> TemplateOptionsSyntax {
        let start = self.peek().full_range().start();

        let recovery_kinds =
            separated_list_recovery_kinds(&EXPRESSION_START_KINDS, SyntaxKind::CommaToken, &ARGUMENT_LIST_TERMINATORS);

        let spec = SeparatedListSpec {
            separator_kind: SyntaxKind::CommaToken,
            terminators: &ARGUMENT_LIST_TERMINATORS,
            recovery_kinds: &recovery_kinds,
            allow_trailing_separator: false,
        };

        let mut options = TemplateOptionsSyntax::builder(self.syntax_source(), start);

        options.push_colon_token(self.expect(SyntaxKind::ColonToken));

        if self.at(SyntaxKind::CloseBraceToken) {
            // The missing option gets the diagnostic for a missing expression.
            options.push_argument(self.parse_argument());
        } else {
            self.parse_separated_list(&mut options, spec, Parser::parse_argument);
        }

        options.build()
    }
}

impl SeparatedListSyntaxSink<ArgumentSyntax> for TemplateOptionsSyntaxBuilder {
    fn push_item(&mut self, item: ArgumentSyntax) {
        TemplateOptionsSyntaxBuilder::push_argument(self, item);
    }

    fn push_separator(&mut self, separator: SyntaxToken) {
        TemplateOptionsSyntaxBuilder::push_separator_token(self, separator);
    }
}

#[cfg(test)]
mod tests {
    use bray_diagnostics::DiagnosticKind;
    use bray_syntax::{SourceSyntaxNode, SyntaxText};

    use crate::parser::expression::test_support::parse_expression_until_semicolon_for_test;

    #[test]
    fn templates_keep_text_and_values_apart() {
        for (source, texts, values) in [
            ("f\"\"", &[] as &[&str], &[] as &[&str]),
            ("f\"http://a // b\"", &["http://a // b"], &[]),
            (
                "f\"{name} has {count + 1} files\"",
                &[" has ", " files"],
                &["{name}", "{count + 1}"],
            ),
            ("f\"\\{{ a }  \\}\\\"\"", &["\\{", "  \\}\\\""], &["{ a }"]),
            (
                "f\"{translate(\"title {x}\", { size = 2 })}: {f\"{a}b\"}\"",
                &[": "],
                &["{translate(\"title {x}\", { size = 2 })}", "{f\"{a}b\"}"],
            ),
            (
                "f\"{price: precision = 2, width = columns}\"",
                &[],
                &["{price: precision = 2, width = columns}"],
            ),
            ("f\"{pair.0}{pair.0.1}\"", &[], &["{pair.0}", "{pair.0.1}"]),
            (
                "f\"\"\"\n    \"{a}\"\n    {call(\n  b\n)}\n    \"\"\"",
                &["\"", "\"\n    "],
                &["{a}", "{call(\n  b\n)}"],
            ),
        ] {
            let (expression, diagnostics) = parse_expression_until_semicolon_for_test(&format!("{source};"));

            assert!(diagnostics.is_empty(), "{source}: {diagnostics:?}");
            assert_eq!(expression.full_text(), source);

            let template = expression
                .primary_expression()
                .and_then(|primary| primary.template_expressions().next())
                .unwrap_or_else(|| panic!("{source} is a template literal"));

            let found = template
                .texts()
                .unwrap_or_else(|| panic!("{source} has a valid layout"))
                .ranges()
                .iter()
                .filter_map(|range| template.source().text_slice(*range))
                .filter(|text| !text.is_empty())
                .collect::<Vec<_>>();

            assert_eq!(found, texts, "{source}");

            let found = template.template_values().map(|value| value.full_text()).collect::<Vec<_>>();

            assert_eq!(found, values, "{source}");
        }
    }

    #[test]
    fn a_wrong_template_gets_one_diagnostic_and_ends_where_it_was_meant_to_end() {
        for (source, expected) in [
            ("f\"{name\"", DiagnosticKind::SyntaxExpectedToken),
            ("f\"{name \"", DiagnosticKind::SyntaxExpectedToken),
            ("f\"\"\"\n    {name\n    \"\"\"", DiagnosticKind::SyntaxExpectedToken),
            ("f\"{first second} {third}\"", DiagnosticKind::SyntaxExpectedToken),
            ("f\"{}\"", DiagnosticKind::SyntaxExpectedExpression),
            ("f\"{ {name} }\"", DiagnosticKind::SyntaxExpectedExpression),
            ("f\"{name: }\"", DiagnosticKind::SyntaxExpectedExpression),
            ("f\"{name: width = 8,}\"", DiagnosticKind::SyntaxExpectedExpression),
            ("f\"{{name\"", DiagnosticKind::LexicalUnescapedTemplateBrace),
            ("f\"a }} b\"", DiagnosticKind::LexicalUnescapedTemplateBrace),
            ("f\"a } b\"", DiagnosticKind::LexicalUnescapedTemplateBrace),
            ("f\"\\q {name}\"", DiagnosticKind::LexicalUnknownEscape),
            (
                "f\"\"\"\n    a\n  {b}\n    \"\"\"",
                DiagnosticKind::LexicalMissingStringIndentation,
            ),
            ("f\"\"\"{a}\n    \"\"\"", DiagnosticKind::LexicalTextAfterOpeningQuotes),
            ("f\"\"\"\n    {a}\"\"\"", DiagnosticKind::LexicalTextBeforeClosingQuotes),
        ] {
            let (expression, diagnostics) = parse_expression_until_semicolon_for_test(&format!("{source};"));

            let kinds = diagnostics.iter().map(|diagnostic| diagnostic.kind()).collect::<Vec<_>>();

            assert_eq!(kinds, [expected], "{source}: {diagnostics:?}");
            assert_eq!(expression.full_text(), source);
        }
    }

    #[test]
    fn a_template_without_an_end_stops_at_the_end_of_its_line() {
        for source in [
            "f\"{name\n;",
            "f\"text {name}\n;",
            "f\"{name // more}\"\n;",
            "f\"{f\"{name\n;",
            "f\"\"\"\n    {name}\n",
            "f\"\"\"\n    {name",
        ] {
            let (_, diagnostics) = parse_expression_until_semicolon_for_test(source);

            let kinds = diagnostics.iter().map(|diagnostic| diagnostic.kind()).collect::<Vec<_>>();

            assert_eq!(
                kinds,
                [DiagnosticKind::LexicalUnterminatedStringLiteral],
                "{source}: {diagnostics:?}"
            );
        }
    }
}
