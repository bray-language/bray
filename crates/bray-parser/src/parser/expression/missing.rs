use bray_source::TextRange;
use bray_syntax::{ExpressionSyntax, PrimaryExpressionSyntax, SyntaxKind, SyntaxToken};

use crate::diagnostic;
use crate::parser::state::Parser;

impl Parser {
    /// Reports a token that can't start an expression, and skips it and what follows it.
    pub(in crate::parser::expression) fn parse_unknown_primary_expression(
        &mut self,
        at_boundary: &mut dyn FnMut(&mut Parser) -> bool,
    ) -> PrimaryExpressionSyntax {
        let skipped = self.peek().range();

        self.report_missing_expression(skipped);

        self.skipped_primary_expression(at_boundary)
    }

    /// Returns an expression that skips what an earlier error rejects.
    pub(in crate::parser::expression) fn skipped_primary_expression(
        &mut self,
        at_boundary: &mut dyn FnMut(&mut Parser) -> bool,
    ) -> PrimaryExpressionSyntax {
        let start = self.peek().full_range().start();
        let mut builder = PrimaryExpressionSyntax::builder(self.syntax_source(), start);

        self.recover_current_and_until_predicate(&mut builder, |parser| parser.at_primary_tail_boundary(at_boundary));

        builder.build()
    }

    /// Reports that an expression is missing here, and returns one without text.
    pub(in crate::parser::expression) fn missing_expression(&mut self) -> ExpressionSyntax {
        let primary = self.missing_primary_expression();

        self.primary_to_expression(primary)
    }

    pub(in crate::parser::expression) fn missing_primary_expression(&mut self) -> PrimaryExpressionSyntax {
        // The error belongs to the expression, so its place is not the next token but the end of the expression.
        let end = TextRange::empty(self.peek().start());

        self.report_missing_expression(end);

        self.absent_primary_expression()
    }

    /// Returns an expression without text where an earlier error already says what is missing.
    pub(in crate::parser::expression) fn absent_expression(&mut self) -> ExpressionSyntax {
        let primary = self.absent_primary_expression();

        self.primary_to_expression(primary)
    }

    fn absent_primary_expression(&mut self) -> PrimaryExpressionSyntax {
        let token = self.peek();
        let missing = SyntaxToken::missing(SyntaxKind::IdentifierToken, token.start());
        let mut builder = PrimaryExpressionSyntax::builder(self.syntax_source(), token.full_range().start());

        builder.push_token(missing);

        builder.build()
    }

    fn report_missing_expression(&mut self, range: TextRange) {
        let source = self.syntax_source();
        let actual = self.peek();

        // The lexer already reported an invalid token, such as a number with a type suffix.
        if actual.kind() == SyntaxKind::InvalidToken {
            return;
        }

        let diagnostic = match actual.is_end_of_file() {
            true => diagnostic::unexpected_eof(&source, SyntaxKind::Expression, actual),
            false => diagnostic::expected_expression(&source, actual, range),
        };

        self.record_syntax_diagnostic(diagnostic);
    }
}
