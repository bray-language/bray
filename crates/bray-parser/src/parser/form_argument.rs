use bray_syntax::{
    SyntaxKind, SyntaxToken, TypeFormArgumentListSyntax, TypeFormArgumentListSyntaxBuilder, TypeFormArgumentSyntax,
};

use super::delimiter::DelimiterDepth;
use super::generic::GENERIC_ARGUMENT_START_KINDS;
use super::separated::{SeparatedListSpec, SeparatedListSyntaxSink, separated_list_recovery_kinds};
use super::state::Parser;

const TYPE_FORM_ARGUMENT_LIST_TERMINATORS: [SyntaxKind; 9] = [
    SyntaxKind::CloseBracketToken,
    SyntaxKind::GreaterToken,
    SyntaxKind::GreaterGreaterToken,
    SyntaxKind::CloseParenToken,
    SyntaxKind::EqualsToken,
    SyntaxKind::SemicolonToken,
    SyntaxKind::OpenBraceToken,
    SyntaxKind::CloseBraceToken,
    SyntaxKind::EndOfFileToken,
];

impl Parser {
    pub(super) fn parse_type_form_argument_list(&mut self) -> TypeFormArgumentListSyntax {
        let start = self.peek().full_range().start();

        let recovery_kinds = separated_list_recovery_kinds(
            &GENERIC_ARGUMENT_START_KINDS,
            SyntaxKind::CommaToken,
            &TYPE_FORM_ARGUMENT_LIST_TERMINATORS,
        );

        let spec = SeparatedListSpec {
            separator_kind: SyntaxKind::CommaToken,
            terminators: &TYPE_FORM_ARGUMENT_LIST_TERMINATORS,
            recovery_kinds: &recovery_kinds,
            allow_trailing_separator: true,
        };

        let mut builder = TypeFormArgumentListSyntax::builder(self.syntax_source(), start);

        builder.push_open_bracket_token(self.expect(SyntaxKind::OpenBracketToken));
        self.parse_separated_list(&mut builder, spec, Parser::parse_type_form_argument);
        builder.push_close_bracket_token(self.expect(SyntaxKind::CloseBracketToken));

        builder.build()
    }

    /// Whether the brackets after `box` hold an array or a slice instead of a storage policy. An array has a `;` between
    /// its element and its length, and no type follows the brackets of a slice.
    pub(super) fn scan_boxed_array(&mut self) -> bool {
        if !self.at(SyntaxKind::OpenBracketToken) {
            return false;
        }

        self.consume();

        let mut groups = DelimiterDepth::default();
        let mut has_length = false;

        while !(groups.is_at_root() && self.at(SyntaxKind::CloseBracketToken)) {
            if self.at_any(&[
                SyntaxKind::OpenBraceToken,
                SyntaxKind::CloseBraceToken,
                SyntaxKind::EndOfFileToken,
            ]) {
                return false;
            }

            has_length |= groups.is_at_root() && self.at(SyntaxKind::SemicolonToken);
            groups.observe_grouping(self.consume().kind());
        }

        self.consume();

        has_length
            || self.at_generic_close()
            || self.at_callable_contract_clause_start()
            || self.at_any(&[
                SyntaxKind::CloseParenToken,
                SyntaxKind::CommaToken,
                SyntaxKind::EqualsToken,
                SyntaxKind::OpenBraceToken,
                SyntaxKind::QuestionToken,
                SyntaxKind::SemicolonToken,
                SyntaxKind::EndOfFileToken,
            ])
    }

    fn parse_type_form_argument(&mut self) -> TypeFormArgumentSyntax {
        let start = self.peek().full_range().start();
        let mut builder = TypeFormArgumentSyntax::builder(self.syntax_source(), start);

        if self.should_parse_generic_argument_as_expression(&TYPE_FORM_ARGUMENT_LIST_TERMINATORS) {
            let mut at_boundary = Parser::at_type_form_argument_boundary;

            builder.push_expression(self.parse_non_assignment_expression_until(&mut at_boundary));
        } else {
            let mut at_boundary = Parser::at_type_form_argument_boundary;

            builder.push_type_expression(self.parse_type_expression_until(&mut at_boundary));
        }

        builder.build()
    }

    fn at_type_form_argument_boundary(&mut self) -> bool {
        self.at(SyntaxKind::CommaToken) || self.at_any(&TYPE_FORM_ARGUMENT_LIST_TERMINATORS)
    }
}

impl SeparatedListSyntaxSink<TypeFormArgumentSyntax> for TypeFormArgumentListSyntaxBuilder {
    fn push_item(&mut self, item: TypeFormArgumentSyntax) {
        TypeFormArgumentListSyntaxBuilder::push_type_form_argument(self, item);
    }

    fn push_separator(&mut self, separator: SyntaxToken) {
        TypeFormArgumentListSyntaxBuilder::push_separator_token(self, separator);
    }
}

#[cfg(test)]
mod tests {
    use bray_diagnostics::{DiagnosticKind, DiagnosticNoteKind};
    use bray_syntax::{SeparatedSyntaxNode, SyntaxText};
    use bray_testing::test_source_store as source_store;

    use super::Parser;
    use crate::test_support::{diagnostic_kinds, source};

    #[test]
    fn parser_parses_type_form_argument_lists() {
        let sources = source_store(["[Heap, 1]"]);
        let snapshot = source(&sources, 0);

        let mut parser = Parser::new(snapshot);

        let list = parser.parse_type_form_argument_list();
        let diagnostics = parser.finish();
        let arguments = list.type_form_arguments().collect::<Vec<_>>();

        let [type_argument, constant_argument] = arguments.as_slice() else {
            panic!("expected two type-form arguments: {arguments:?}");
        };

        assert_eq!(list.full_text(), "[Heap, 1]");
        assert_eq!(list.separator_tokens().count(), 1);
        assert_eq!(type_argument.type_expressions().count(), 1);
        assert_eq!(constant_argument.expressions().count(), 1);
        assert!(diagnostics.is_empty());
    }

    #[test]
    fn an_array_behind_box_lacks_only_its_parentheses() {
        for text in [
            "box [u8; 4]",
            "box [u8]",
            "box [box [u8; 4]; 2]",
            "List<box [u8; 4]>",
            "(box [u8], u8)",
            "box [List<[u8; 4]>; 2]",
        ] {
            let sources = source_store([text]);
            let parsed = crate::parse_type_expression_fragment(&source(&sources, 0));
            let brackets = text.matches("box [").count();

            assert_eq!(parsed.type_expression().full_text(), text);

            assert_eq!(
                diagnostic_kinds(parsed.diagnostics()),
                vec![DiagnosticKind::SyntaxExpectedToken; brackets],
                "{text}"
            );

            for diagnostic in parsed.diagnostics().iter() {
                assert_eq!(
                    diagnostic.notes().iter().map(|note| note.kind()).collect::<Vec<_>>(),
                    [DiagnosticNoteKind::ParenthesizeBoxedArray],
                    "{text}"
                );
            }
        }

        for text in [
            "box ([u8; 4])",
            "box ([u8])",
            "box[Pages] [u8; 4]",
            "box[Pages<[u8; 4]>] u8",
            "box[Heap, 1] [u8]",
        ] {
            let sources = source_store([text]);
            let parsed = crate::parse_type_expression_fragment(&source(&sources, 0));

            assert!(parsed.diagnostics().is_empty(), "{text}: {:?}", parsed.diagnostics());
        }
    }
}
