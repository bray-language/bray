use bray_syntax::{
    GenericArgumentListSyntax, GenericArgumentListSyntaxBuilder, GenericArgumentSyntax, GenericConstParameterSyntax,
    GenericParameterListSyntax, GenericParameterListSyntaxBuilder, GenericTypeParameterSyntax, SyntaxKind, SyntaxToken,
    TypeFormArgumentListSyntax, TypeFormArgumentListSyntaxBuilder, TypeFormArgumentSyntax,
};

use super::delimiter::DelimiterDepth;
use super::expression::at_infix_operator;
use super::separated::{SeparatedListSpec, SeparatedListSyntaxSink, separated_list_recovery_kinds};
use super::state::Parser;

const GENERIC_PARAMETER_START_KINDS: [SyntaxKind; 2] = [SyntaxKind::ConstKeyword, SyntaxKind::IdentifierToken];

const GENERIC_PARAMETER_LIST_TERMINATORS: [SyntaxKind; 10] = [
    SyntaxKind::GreaterToken,
    SyntaxKind::GreaterGreaterToken,
    SyntaxKind::OpenParenToken,
    SyntaxKind::CloseParenToken,
    SyntaxKind::WithKeyword,
    SyntaxKind::EqualsToken,
    SyntaxKind::OpenBraceToken,
    SyntaxKind::SemicolonToken,
    SyntaxKind::CloseBraceToken,
    SyntaxKind::EndOfFileToken,
];

const GENERIC_CONST_PARAMETER_TYPE_BOUNDARY_KINDS: [SyntaxKind; 10] = [
    SyntaxKind::CommaToken,
    SyntaxKind::GreaterToken,
    SyntaxKind::GreaterGreaterToken,
    SyntaxKind::CloseParenToken,
    SyntaxKind::WithKeyword,
    SyntaxKind::EqualsToken,
    SyntaxKind::OpenBraceToken,
    SyntaxKind::SemicolonToken,
    SyntaxKind::CloseBraceToken,
    SyntaxKind::EndOfFileToken,
];

const GENERIC_ARGUMENT_START_KINDS: [SyntaxKind; 26] = [
    SyntaxKind::AmpersandToken,
    SyntaxKind::AmpersandAmpersandToken,
    SyntaxKind::BangToken,
    SyntaxKind::BinaryIntegerLiteralToken,
    SyntaxKind::ByteStringLiteralToken,
    SyntaxKind::BoxKeyword,
    SyntaxKind::CharacterLiteralToken,
    SyntaxKind::DecimalIntegerLiteralToken,
    SyntaxKind::FalseKeyword,
    SyntaxKind::FuncKeyword,
    SyntaxKind::HexadecimalIntegerLiteralToken,
    SyntaxKind::IdentifierToken,
    SyntaxKind::ImaginaryLiteralToken,
    SyntaxKind::MinusToken,
    SyntaxKind::NoneKeyword,
    SyntaxKind::OpenBracketToken,
    SyntaxKind::OpenParenToken,
    SyntaxKind::RealLiteralToken,
    SyntaxKind::SelfTypeKeyword,
    SyntaxKind::SelfValueKeyword,
    SyntaxKind::StringLiteralToken,
    SyntaxKind::TildeToken,
    SyntaxKind::TrueKeyword,
    SyntaxKind::TupleElementIndexToken,
    SyntaxKind::UnitKeyword,
    SyntaxKind::ViewKeyword,
];

const GENERIC_ARGUMENT_LIST_TERMINATORS: [SyntaxKind; 9] = [
    SyntaxKind::GreaterToken,
    SyntaxKind::GreaterGreaterToken,
    SyntaxKind::CloseParenToken,
    SyntaxKind::CloseBracketToken,
    SyntaxKind::EqualsToken,
    SyntaxKind::SemicolonToken,
    SyntaxKind::OpenBraceToken,
    SyntaxKind::CloseBraceToken,
    SyntaxKind::EndOfFileToken,
];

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

enum GenericParameterSyntaxItem {
    Type(GenericTypeParameterSyntax),
    Const(GenericConstParameterSyntax),
}

impl Parser {
    pub(super) fn parse_generic_parameter_list(&mut self) -> GenericParameterListSyntax {
        let start = self.peek().full_range().start();

        let recovery_kinds = separated_list_recovery_kinds(
            &GENERIC_PARAMETER_START_KINDS,
            SyntaxKind::CommaToken,
            &GENERIC_PARAMETER_LIST_TERMINATORS,
        );

        let spec = SeparatedListSpec {
            separator_kind: SyntaxKind::CommaToken,
            terminators: &GENERIC_PARAMETER_LIST_TERMINATORS,
            recovery_kinds: &recovery_kinds,
            allow_trailing_separator: true,
        };

        let mut builder = GenericParameterListSyntax::builder(self.syntax_source(), start);

        builder.push_less_token(self.expect(SyntaxKind::LessToken));

        self.parse_separated_list_until(
            &mut builder,
            spec,
            Parser::at_generic_parameter_list_end,
            Parser::parse_generic_parameter,
        );

        builder.push_greater_token(self.expect_generic_close());

        builder.build()
    }

    fn parse_generic_parameter(&mut self) -> GenericParameterSyntaxItem {
        if self.at(SyntaxKind::ConstKeyword) {
            return GenericParameterSyntaxItem::Const(self.parse_generic_const_parameter());
        }

        GenericParameterSyntaxItem::Type(self.parse_generic_type_parameter())
    }

    fn parse_generic_type_parameter(&mut self) -> GenericTypeParameterSyntax {
        let start = self.peek().full_range().start();
        let mut builder = GenericTypeParameterSyntax::builder(self.syntax_source(), start);

        builder.push_identifier_token(self.parse_identifier());

        builder.build()
    }

    fn parse_generic_const_parameter(&mut self) -> GenericConstParameterSyntax {
        let start = self.peek().full_range().start();
        let mut builder = GenericConstParameterSyntax::builder(self.syntax_source(), start);

        builder.push_const_keyword(self.expect(SyntaxKind::ConstKeyword));

        let mut at_type_boundary = Parser::at_generic_const_parameter_type_boundary;

        builder.push_typed_identifier(self.parse_typed_identifier_until(&mut at_type_boundary));

        builder.build()
    }

    fn at_generic_const_parameter_type_boundary(&mut self) -> bool {
        self.at_generic_close()
            || self.at_any(&GENERIC_CONST_PARAMETER_TYPE_BOUNDARY_KINDS)
            // The parameters of a callable follow a list without its `>`.
            || self.at(SyntaxKind::OpenParenToken) && !self.scan_ahead(Parser::scan_trait_qualification)
    }

    fn at_generic_parameter_list_end(&mut self) -> bool {
        self.at_generic_close() || self.at_any(&GENERIC_PARAMETER_LIST_TERMINATORS)
    }

    pub(super) fn parse_generic_argument_list(&mut self) -> GenericArgumentListSyntax {
        let start = self.peek().full_range().start();

        let recovery_kinds = separated_list_recovery_kinds(
            &GENERIC_ARGUMENT_START_KINDS,
            SyntaxKind::CommaToken,
            &GENERIC_ARGUMENT_LIST_TERMINATORS,
        );

        let spec = SeparatedListSpec {
            separator_kind: SyntaxKind::CommaToken,
            terminators: &GENERIC_ARGUMENT_LIST_TERMINATORS,
            recovery_kinds: &recovery_kinds,
            allow_trailing_separator: true,
        };

        let mut builder = GenericArgumentListSyntax::builder(self.syntax_source(), start);

        builder.push_less_token(self.expect(SyntaxKind::LessToken));

        self.parse_separated_list_until(
            &mut builder,
            spec,
            Parser::at_generic_argument_list_end,
            Parser::parse_generic_argument,
        );

        builder.push_greater_token(self.expect_generic_close());

        builder.build()
    }

    fn parse_generic_argument(&mut self) -> GenericArgumentSyntax {
        let start = self.peek().full_range().start();
        let mut builder = GenericArgumentSyntax::builder(self.syntax_source(), start);

        if self.should_parse_generic_argument_as_expression(&GENERIC_ARGUMENT_LIST_TERMINATORS) {
            let mut at_boundary = Parser::at_generic_argument_boundary;

            builder.push_expression(self.parse_non_assignment_expression_until(&mut at_boundary));
        } else {
            let mut at_boundary = Parser::at_generic_argument_boundary;

            builder.push_type_expression(self.parse_type_expression_until(&mut at_boundary));
        }

        builder.build()
    }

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

    fn at_generic_argument_boundary(&mut self) -> bool {
        self.at_generic_close() || self.at(SyntaxKind::CommaToken) || self.at_any(&GENERIC_ARGUMENT_LIST_TERMINATORS)
    }

    fn at_generic_argument_list_end(&mut self) -> bool {
        self.at_generic_close() || self.at_any(&GENERIC_ARGUMENT_LIST_TERMINATORS)
    }

    fn at_type_form_argument_boundary(&mut self) -> bool {
        self.at(SyntaxKind::CommaToken) || self.at_any(&TYPE_FORM_ARGUMENT_LIST_TERMINATORS)
    }

    fn should_parse_generic_argument_as_expression(&mut self, terminators: &[SyntaxKind]) -> bool {
        self.scan_ahead(|scan| scan.scan_generic_argument_is_expression(terminators))
    }

    /// Reads the argument once and stops at the first part that no type can have: an operator, the start of an operand
    /// that is only an expression, or a second element in the brackets of an array.
    fn scan_generic_argument_is_expression(&mut self, terminators: &[SyntaxKind]) -> bool {
        let mut depth = DelimiterDepth::default();
        let mut open = Vec::new();
        let mut prefix = SyntaxKind::OpenParenToken;

        loop {
            if self.at_generic_close() {
                if depth.is_at_root() {
                    return false;
                }

                depth.observe_grouping_or_angle(self.consume_type_punctuation().kind());
                continue;
            }

            let kind = self.peek().kind();

            if kind == SyntaxKind::EndOfFileToken {
                return false;
            }

            if depth.is_at_root() {
                let expects_operand = matches!(
                    prefix,
                    SyntaxKind::OpenParenToken
                        | SyntaxKind::OpenBracketToken
                        | SyntaxKind::CommaToken
                        | SyntaxKind::AmpersandToken
                        | SyntaxKind::AmpersandAmpersandToken
                        | SyntaxKind::BoxKeyword
                        | SyntaxKind::MutKeyword
                        | SyntaxKind::ArrowToken
                );

                if expects_operand && self.at_operand_of_expression_only() {
                    return true;
                }

                // The brackets after `box` hold a storage policy.
                let opens_group = kind == SyntaxKind::OpenParenToken
                    || kind == SyntaxKind::OpenBracketToken && prefix != SyntaxKind::BoxKeyword;

                if opens_group && expects_operand {
                    prefix = self.consume().kind();
                    open.push(prefix);
                    continue;
                }

                match (open.last(), kind) {
                    (Some(SyntaxKind::OpenParenToken), SyntaxKind::CloseParenToken)
                    | (Some(SyntaxKind::OpenBracketToken), SyntaxKind::CloseBracketToken) => {
                        open.pop();
                        prefix = self.consume().kind();
                        continue;
                    }
                    (Some(SyntaxKind::OpenBracketToken), SyntaxKind::CommaToken) => return true,
                    // The length of an array is an expression in a type too, so the scan skips it.
                    (Some(SyntaxKind::OpenBracketToken), SyntaxKind::SemicolonToken) => {
                        open.pop();
                        depth.observe_grouping(SyntaxKind::OpenBracketToken);
                        prefix = SyntaxKind::CloseBracketToken;
                        self.consume();
                        continue;
                    }
                    _ => {}
                }

                // Only an expression has parentheses or brackets after a name, except in `T(Trait).Member`. The prefix
                // of a name with generic arguments is their `<`.
                if matches!(prefix, SyntaxKind::IdentifierToken | SyntaxKind::LessToken) {
                    if kind == SyntaxKind::OpenBracketToken {
                        return true;
                    }

                    if kind == SyntaxKind::OpenParenToken && !self.scan_ahead(Parser::scan_trait_qualification) {
                        return true;
                    }
                }

                if open.is_empty() && (kind == SyntaxKind::CommaToken || terminators.contains(&kind)) {
                    return false;
                }

                if kind != SyntaxKind::LessToken
                    && at_infix_operator(kind)
                    && !(expects_operand
                        && matches!(kind, SyntaxKind::AmpersandToken | SyntaxKind::AmpersandAmpersandToken))
                {
                    return true;
                }

                if kind != SyntaxKind::OpenBracketToken || prefix != SyntaxKind::BoxKeyword {
                    prefix = kind;
                }
            }

            depth.observe_grouping_or_angle(self.consume().kind());
        }
    }

    fn at_operand_of_expression_only(&mut self) -> bool {
        // A callable type can start with `const` too.
        at_generic_argument_expression_only_start(self.peek().kind())
            || self.at(SyntaxKind::ConstKeyword) && self.lookahead(1).kind() == SyntaxKind::LambdaKeyword
    }

    /// Whether the next parentheses name the trait of a member, as in `T(Trait).Member`.
    ///
    /// This doesn't parse the arguments of the trait. Each of them can name another trait, so nested ones would be parsed
    /// again at every level.
    fn scan_trait_qualification(&mut self) -> bool {
        self.consume();

        if !self.at(SyntaxKind::IdentifierToken) {
            return false;
        }

        while self.at_any(&[SyntaxKind::IdentifierToken, SyntaxKind::DotToken]) {
            self.consume();
        }

        if self.at(SyntaxKind::LessToken) && !self.skip_generic_argument_list() {
            return false;
        }

        if !self.at(SyntaxKind::CloseParenToken) {
            return false;
        }

        self.consume();

        self.at(SyntaxKind::DotToken)
    }

    /// Moves behind the `>` that matches the `<` at the cursor, and returns whether there is one before the end of what
    /// surrounds the `<`. A `<` or `>` inside other delimiters doesn't count.
    fn skip_generic_argument_list(&mut self) -> bool {
        let mut groups = DelimiterDepth::default();
        let mut lists = 0usize;

        while !self.at(SyntaxKind::EndOfFileToken) {
            if groups.is_at_root() && self.at_generic_close() {
                self.consume_type_punctuation();
                lists -= 1;

                if lists == 0 {
                    return true;
                }

                continue;
            }

            if groups.is_at_root()
                && self.at_any(&[
                    SyntaxKind::CloseParenToken,
                    SyntaxKind::CloseBracketToken,
                    SyntaxKind::CloseBraceToken,
                    SyntaxKind::SemicolonToken,
                ])
            {
                return false;
            }

            let kind = self.consume().kind();

            if groups.is_at_root() && kind == SyntaxKind::LessToken {
                lists += 1;
            }

            groups.observe_grouping(kind);
        }

        false
    }
}

impl SeparatedListSyntaxSink<GenericParameterSyntaxItem> for GenericParameterListSyntaxBuilder {
    fn push_item(&mut self, item: GenericParameterSyntaxItem) {
        match item {
            GenericParameterSyntaxItem::Type(parameter) => {
                GenericParameterListSyntaxBuilder::push_generic_type_parameter(self, parameter);
            }
            GenericParameterSyntaxItem::Const(parameter) => {
                GenericParameterListSyntaxBuilder::push_generic_const_parameter(self, parameter);
            }
        }
    }

    fn push_separator(&mut self, separator: SyntaxToken) {
        GenericParameterListSyntaxBuilder::push_separator_token(self, separator);
    }
}

impl SeparatedListSyntaxSink<GenericArgumentSyntax> for GenericArgumentListSyntaxBuilder {
    fn push_item(&mut self, item: GenericArgumentSyntax) {
        GenericArgumentListSyntaxBuilder::push_generic_argument(self, item);
    }

    fn push_separator(&mut self, separator: SyntaxToken) {
        GenericArgumentListSyntaxBuilder::push_separator_token(self, separator);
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

fn at_generic_argument_expression_only_start(kind: SyntaxKind) -> bool {
    kind.is_literal()
        || matches!(
            kind,
            SyntaxKind::BangToken
                | SyntaxKind::FalseKeyword
                | SyntaxKind::IfKeyword
                | SyntaxKind::LambdaKeyword
                | SyntaxKind::MatchKeyword
                | SyntaxKind::MinusToken
                | SyntaxKind::NoneKeyword
                | SyntaxKind::SelfValueKeyword
                | SyntaxKind::TildeToken
                | SyntaxKind::TrueKeyword
                | SyntaxKind::TupleElementIndexToken
        )
}

#[cfg(test)]
mod tests {
    use bray_diagnostics::DiagnosticKind;
    use bray_syntax::SeparatedSyntaxNode;
    use bray_syntax::{SyntaxKind, SyntaxText};
    use bray_testing::test_source_store as source_store;

    use super::super::state::Parser;
    use crate::test_support::{diagnostic_kinds, source};

    #[test]
    fn borrow_type_prefixes_do_not_hide_constant_conjunctions() {
        for text in [
            "< &&mut T, left && right>",
            "< box &&T, &left && right>",
            "< &mut &&T, (left && right)>",
            "< box[Heap] &&T, [left] && right>",
            "< (&&T, &&mut T), ((left && right))>",
            "< [&&T; left && right], left & right>",
            "< func(value: &&T) -> &&T requires(left && right), left << right>",
            "< Container< &&T, left && right>, left @ right>",
        ] {
            let sources = source_store([text]);
            let mut parser = Parser::new(source(&sources, 0));
            let list = parser.parse_generic_argument_list();
            let arguments = list.generic_arguments().collect::<Vec<_>>();

            assert_eq!(arguments.len(), 2, "{text}: {:?}", parser.finish());
            assert_eq!(arguments[0].type_expressions().count(), 1);
            assert_eq!(arguments[1].expressions().count(), 1);
            assert_eq!(list.full_text(), text);
            assert!(parser.finish().is_empty(), "{text}");
        }
    }

    #[test]
    fn nested_storage_constants_parse_as_generic_value_arguments() {
        let mut argument = "N".to_owned();

        for _ in 0..12 {
            argument = format!("box[ {argument} ](value) + 1");

            let sources = source_store([format!("Array< {argument}>")]);
            let parsed = crate::parse_type_expression_fragment(&source(&sources, 0));

            assert!(!parsed.is_recovered());
            assert!(parsed.diagnostics().is_empty());

            let lists = parsed.type_expression().generic_argument_lists().collect::<Vec<_>>();

            let [list] = lists.as_slice() else {
                panic!("the parsed type has one generic argument list");
            };

            let arguments = list.generic_arguments().collect::<Vec<_>>();

            let [value] = arguments.as_slice() else {
                panic!("the parsed type has one generic argument");
            };

            let expressions = value.expressions().collect::<Vec<_>>();

            let [expression] = expressions.as_slice() else {
                panic!("the argument is a value expression");
            };

            assert!(value.type_expressions().next().is_none());

            assert_eq!(
                expression.operator_token().map(|token| token.kind()),
                Some(SyntaxKind::PlusToken)
            );

            assert_eq!(expression.full_text().trim(), argument);
        }
    }

    #[test]
    fn calls_and_elements_are_constant_arguments() {
        for (argument, is_type) in [
            ("count()", false),
            ("larger(larger(2))", false),
            ("same<3>()", false),
            ("limits.size()", false),
            ("SIZES[0]", false),
            ("pair().right", false),
            ("pair(left, right).right", false),
            ("T(Iterable).Element", true),
            ("[3, 2, 1, 0]", false),
            ("[first, second]", false),
            ("[0; 16]", false),
            ("[count(); 16]", false),
            ("[[1, 2], [3, 4]]", false),
            ("lambda() -> T { return first < second; }", false),
            ("const lambda() -> T { return first; }", false),
            ("if first { yield 1; } else { yield 2; }", false),
            ("[const lambda() -> T { return first; }, second]", false),
            ("const func() -> T", true),
            ("[const func() -> T; 2]", true),
            ("([1, 2], [3, 4])", false),
            ("[(first, second), third]", false),
            ("[[first; 2], second]", false),
            ("[T(Convert<(1 > 2)>).Output, second]", false),
            ("[T(Convert<(1 > 2)>).Output]", true),
            ("box[Heap] [T; 2]", true),
            ("[[T; 1 + 2]; 1 > 2]", true),
            ("[T]", true),
            ("[T; 16]", true),
            ("[(T, T); 16]", true),
            ("[Map<T, T>]", true),
            ("[[T; 2]; 16]", true),
            ("T(Convert<U>).Output", true),
            ("List<T>(Iterable).Element", true),
            ("func(pos value: T) -> List<T>", true),
        ] {
            let text = format!("< {argument}, T>");
            let sources = source_store([text.as_str()]);
            let mut parser = Parser::new(source(&sources, 0));
            let list = parser.parse_generic_argument_list();
            let arguments = list.generic_arguments().collect::<Vec<_>>();

            assert_eq!(arguments.len(), 2, "{text}");
            assert_eq!(arguments[0].type_expressions().count(), usize::from(is_type), "{text}");
            assert_eq!(arguments[0].expressions().count(), usize::from(!is_type), "{text}");
            assert_eq!(list.full_text(), text);
            assert!(parser.finish().is_empty(), "{text}");
        }
    }

    #[test]
    fn nested_array_arguments_are_read_once() {
        const LEVELS: usize = 40;

        for (open, close, is_type) in [
            ("[T(X<", ">).E]", true),
            ("T(X<", ">).E", true),
            ("[f<", ">(), first]", false),
        ] {
            let text = format!("<{}T{}>", open.repeat(LEVELS), close.repeat(LEVELS));
            let sources = source_store([text.as_str()]);
            let mut parser = Parser::new(source(&sources, 0));

            let list = parser.parse_generic_argument_list();
            let arguments = list.generic_arguments().collect::<Vec<_>>();

            assert_eq!(arguments.len(), 1, "{text}");
            assert_eq!(arguments[0].type_expressions().count(), usize::from(is_type), "{text}");
            assert_eq!(list.full_text(), text);
        }

        let text = format!("<{}u8{}>", "[".repeat(100_000), "]".repeat(100_000));
        let sources = source_store([text.as_str()]);
        let mut parser = Parser::new(source(&sources, 0));

        parser.parse_generic_argument_list();

        assert!(diagnostic_kinds(&parser.finish()).contains(&DiagnosticKind::SyntaxNestingLimitExceeded));
    }

    #[test]
    fn a_comparison_inside_a_call_is_no_trait_with_arguments() {
        for (text, is_type) in [
            ("<T(limit < 3).Output>", false),
            ("<T(limit < 3)>", false),
            ("<T(Convert<U>).Output>", true),
        ] {
            let sources = source_store([text]);
            let mut parser = Parser::new(source(&sources, 0));

            let list = parser.parse_generic_argument_list();

            assert_eq!(
                list.generic_arguments()
                    .map(|argument| argument.type_expressions().count())
                    .sum::<usize>(),
                usize::from(is_type),
                "{text}"
            );
        }

        let functions = "func f() { let x = a < limit(b < 3); }".repeat(40_000);
        let sources = source_store([format!("module app; {functions}").as_str()]);

        assert!(crate::parse_source_unit(&source(&sources, 0)).diagnostics().is_empty());
    }

    #[test]
    fn const_parameters_have_types_with_parentheses() {
        for text in [
            "<T, const V: T(Shown).Item>",
            "<T, const V: &T(Shown<i32, 2>).Item?, U>",
            "<T, const V: (T(Shown).Item, i32)>",
            "<T, const V: Cell<T(Shown).Item>>",
        ] {
            let sources = source_store([text]);
            let mut parser = Parser::new(source(&sources, 0));

            let list = parser.parse_generic_parameter_list();

            assert_eq!(list.full_text(), text);
            assert_eq!(list.generic_const_parameters().count(), 1, "{text}");
            assert!(parser.finish().is_empty(), "{text}");
        }

        let sources = source_store(["<const N: usize(pos value: i32)"]);
        let mut parser = Parser::new(source(&sources, 0));

        assert_eq!(parser.parse_generic_parameter_list().full_text(), "<const N: usize");
    }

    #[test]
    fn malformed_array_arguments_are_reported() {
        for text in [
            "<[]>", "<[,]>", "<[1,,2]>", "<[1 2]>", "<[1, 2>", "<[1; ]>", "<[; 2]>", "<[1, 2", "<[",
        ] {
            let sources = source_store([text]);
            let mut parser = Parser::new(source(&sources, 0));

            let list = parser.parse_generic_argument_list();

            assert_eq!(list.full_text(), text);
            assert!(!parser.finish().is_empty(), "{text}");
        }
    }

    #[test]
    fn parser_parses_generic_parameter_lists() {
        let sources = source_store(["<T, const N: Int,>"]);
        let snapshot = source(&sources, 0);

        let mut parser = Parser::new(snapshot);

        let list = parser.parse_generic_parameter_list();
        let diagnostics = parser.finish();

        assert_eq!(list.full_text(), "<T, const N: Int,>");
        assert_eq!(list.generic_type_parameters().count(), 1);
        assert_eq!(list.generic_const_parameters().count(), 1);
        assert_eq!(list.separator_tokens().count(), 2);
        assert!(diagnostics.is_empty());
    }

    #[test]
    fn parser_represents_missing_generic_parameter_separators() {
        let sources = source_store(["<T const N: Int>"]);
        let snapshot = source(&sources, 0);

        let mut parser = Parser::new(snapshot);

        let list = parser.parse_generic_parameter_list();
        let diagnostics = parser.finish();
        let separators = list.separator_tokens().collect::<Vec<_>>();

        let [separator] = separators.as_slice() else {
            panic!("expected one separator token: {separators:?}");
        };

        assert_eq!(list.full_text(), "<T const N: Int>");
        assert!(separator.is_missing());

        assert_eq!(diagnostic_kinds(&diagnostics), [DiagnosticKind::SyntaxExpectedToken]);
    }

    #[test]
    fn parser_recovers_bad_tokens_inside_generic_parameter_lists() {
        let sources = source_store(["<T, $, U>"]);
        let snapshot = source(&sources, 0);

        let mut parser = Parser::new(snapshot);

        let list = parser.parse_generic_parameter_list();
        let diagnostics = parser.finish();
        let skipped_syntax = list.skipped_syntax().collect::<Vec<_>>();

        let [skipped] = skipped_syntax.as_slice() else {
            panic!("expected one skipped-syntax node: {skipped_syntax:?}");
        };

        assert_eq!(list.full_text(), "<T, $, U>");
        assert_eq!(list.generic_type_parameters().count(), 3);
        assert_eq!(skipped.full_text(), "$");

        assert_eq!(
            diagnostic_kinds(&diagnostics),
            [
                DiagnosticKind::LexicalInvalidCharacter,
                DiagnosticKind::SyntaxExpectedToken,
            ]
        );
    }

    #[test]
    fn parser_parses_generic_argument_lists() {
        let sources = source_store(["<T, 1 + 2,>"]);
        let snapshot = source(&sources, 0);

        let mut parser = Parser::new(snapshot);

        let list = parser.parse_generic_argument_list();
        let diagnostics = parser.finish();
        let arguments = list.generic_arguments().collect::<Vec<_>>();

        let [type_argument, constant_argument] = arguments.as_slice() else {
            panic!("expected two generic arguments: {arguments:?}");
        };

        assert_eq!(list.full_text(), "<T, 1 + 2,>");
        assert_eq!(list.separator_tokens().count(), 2);
        assert_eq!(type_argument.type_expressions().count(), 1);
        assert_eq!(constant_argument.expressions().count(), 1);
        assert!(diagnostics.is_empty());
    }

    #[test]
    fn parser_splits_adjacent_nested_generic_closes() {
        let sources = source_store(["<Outer<Middle<Inner<T>>>>"]);
        let snapshot = source(&sources, 0);
        let mut parser = Parser::new(snapshot);

        let list = parser.parse_generic_argument_list();
        let diagnostics = parser.finish();

        assert_eq!(list.full_text(), "<Outer<Middle<Inner<T>>>>");
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
    }

    #[test]
    fn parser_treats_unit_as_a_type_generic_argument() {
        let sources = source_store(["<unit>"]);
        let snapshot = source(&sources, 0);

        let mut parser = Parser::new(snapshot);

        let list = parser.parse_generic_argument_list();
        let diagnostics = parser.finish();
        let arguments = list.generic_arguments().collect::<Vec<_>>();

        let [argument] = arguments.as_slice() else {
            panic!("expected one generic argument");
        };

        assert_eq!(argument.type_expressions().count(), 1);
        assert_eq!(argument.expressions().count(), 0);
        assert!(diagnostics.is_empty());
    }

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
}
