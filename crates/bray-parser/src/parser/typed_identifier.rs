use bray_diagnostics::DiagnosticNoteKind;
use bray_syntax::{SyntaxKind, SyntaxToken, TypeAnnotationSyntax, TypeExpressionSyntax, TypedIdentifierSyntax};

use super::state::Parser;

impl Parser {
    pub(super) fn parse_typed_identifier_until(
        &mut self,
        at_type_boundary: &mut dyn FnMut(&mut Parser) -> bool,
    ) -> TypedIdentifierSyntax {
        let start = self.peek().full_range().start();
        let mut builder = TypedIdentifierSyntax::builder(self.syntax_source(), start);

        if self.at_type_before_name() {
            let range = self.peek().range();

            self.report_foreign_form(range, DiagnosticNoteKind::WriteNameBeforeType);
            builder.push_skipped_tokens(Vec::from_iter(self.skip_one()));
            builder.push_identifier_token(self.parse_identifier());
            builder.push_type_annotation(self.missing_type_annotation());

            return builder.build();
        }

        builder.push_identifier_token(self.parse_identifier());
        builder.push_type_annotation(self.parse_type_annotation_until(at_type_boundary));

        builder.build()
    }

    fn missing_type_annotation(&mut self) -> TypeAnnotationSyntax {
        let start = self.peek().full_range().start();
        let mut builder = TypeAnnotationSyntax::builder(self.syntax_source(), start);

        builder.push_colon_token(SyntaxToken::missing(SyntaxKind::ColonToken, self.peek().start()));
        builder.push_type_expression(self.missing_type_expression());

        builder.build()
    }

    pub(super) fn parse_type_annotation_until(
        &mut self,
        at_type_boundary: &mut dyn FnMut(&mut Parser) -> bool,
    ) -> TypeAnnotationSyntax {
        let start = self.peek().full_range().start();
        let mut builder = TypeAnnotationSyntax::builder(self.syntax_source(), start);

        let (colon, type_expression) = self.parse_colon_and_type_until(at_type_boundary);

        builder.push_colon_token(colon);
        builder.push_type_expression(type_expression);

        builder.build()
    }

    /// Parses a colon and the type after it. When both are missing, the error at the colon is the only one.
    pub(super) fn parse_colon_and_type_until(
        &mut self,
        at_type_boundary: &mut dyn FnMut(&mut Parser) -> bool,
    ) -> (SyntaxToken, TypeExpressionSyntax) {
        let colon = self.parse_with_syntax_note(DiagnosticNoteKind::WriteTypeOfName, |parser| {
            parser.expect(SyntaxKind::ColonToken)
        });

        let type_expression = if colon.is_missing() && at_type_boundary(self) {
            self.missing_type_expression()
        } else {
            self.parse_type_expression_until(at_type_boundary)
        };

        (colon, type_expression)
    }
}
