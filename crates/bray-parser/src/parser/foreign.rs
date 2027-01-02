use bray_diagnostics::{DiagnosticNote, DiagnosticNoteKind};
use bray_source::{TextRange, TextSize};
use bray_syntax::{MatchBodySyntaxBuilder, ParameterListSyntaxBuilder, SyntaxKind, SyntaxToken, TypeExpressionSyntax};

use crate::diagnostic;

use super::delimiter::DelimiterDepth;
use super::recovery::RecoverySyntaxSink;
use super::state::Parser;

impl Parser {
    /// Reports a form of another language. The tokens that the parser skips right after it give no further error.
    pub(super) fn report_foreign_form(&mut self, range: TextRange, note: DiagnosticNoteKind) {
        let source = self.syntax_source();

        self.record_syntax_diagnostic(diagnostic::foreign_form(&source, range, DiagnosticNote::new(note)));
    }

    /// Reads the next token of another language as the one that Bray has for it, and reports it.
    pub(super) fn take_foreign_token(&mut self, kind: SyntaxKind) -> SyntaxToken {
        let source = self.syntax_source();
        let range = self.peek().range();

        self.record_syntax_diagnostic(diagnostic::foreign_token(&source, range, kind));

        self.consume().with_kind(kind)
    }

    /// Whether `()` follows, which other languages write for the value that says nothing and for its type.
    pub(super) fn at_foreign_unit(&self) -> bool {
        self.at(SyntaxKind::OpenParenToken)
            && self.lookahead(1).kind() == SyntaxKind::CloseParenToken
            && self.adjacent_at(2, SyntaxKind::EqualsToken, SyntaxKind::GreaterToken).is_none()
    }

    /// Reads `()` as the token that Bray has for it, and reports it. Returns the ones to skip and then that token.
    pub(super) fn take_foreign_unit(&mut self, kind: SyntaxKind) -> (Vec<SyntaxToken>, SyntaxToken) {
        self.report_foreign_unit(kind);

        (Vec::from_iter(self.skip_one()), self.consume().with_kind(kind))
    }

    fn report_foreign_unit(&mut self, kind: SyntaxKind) {
        let source = self.syntax_source();
        let range = self.peek().range().cover(self.lookahead(1).range());

        self.record_syntax_diagnostic(diagnostic::foreign_token(&source, range, kind));
    }

    pub(super) fn parse_foreign_unit_type(&mut self) -> TypeExpressionSyntax {
        let start = self.peek().full_range().start();
        let mut builder = TypeExpressionSyntax::builder(self.syntax_source(), start);

        self.report_foreign_unit(SyntaxKind::UnitKeyword);

        // Nothing is skipped, so the types around this one keep their meaning.
        builder.push_unit_keyword(self.consume().with_kind(SyntaxKind::UnitKeyword));
        builder.push_close_paren_token(self.consume());

        builder.build()
    }

    /// Skips tokens up to one outside all brackets that `is_end` accepts.
    pub(super) fn skip_balanced_until(
        &mut self,
        mut is_end: impl FnMut(&mut Parser, SyntaxKind) -> bool,
    ) -> Vec<SyntaxToken> {
        let mut depth = DelimiterDepth::default();
        let mut skipped = Vec::new();

        while !self.at(SyntaxKind::EndOfFileToken) {
            let kind = self.peek().kind();

            if depth.is_at_root() && is_end(self, kind) {
                break;
            }

            depth.observe_grouping(kind);
            skipped.extend(self.skip_one());
        }

        skipped
    }

    /// Skips tokens up to the next block and that block.
    fn skip_through_block(&mut self) -> Vec<SyntaxToken> {
        let mut skipped = self
            .skip_balanced_until(|_, kind| matches!(kind, SyntaxKind::OpenBraceToken | SyntaxKind::CloseBraceToken));

        if self.at(SyntaxKind::OpenBraceToken) {
            skipped.extend(self.skip_one());
            skipped.extend(self.skip_balanced_until(|_, kind| kind == SyntaxKind::CloseBraceToken));
            skipped.extend(self.skip_one());
        }

        skipped
    }

    /// Returns where two tokens of these kinds end that stand next to each other, such as the two `+` of `++`.
    pub(super) fn end_of_adjacent(&self, first: SyntaxKind, second: SyntaxKind) -> Option<TextSize> {
        self.adjacent_at(0, first, second)
    }

    fn adjacent_at(&self, distance: usize, first: SyntaxKind, second: SyntaxKind) -> Option<TextSize> {
        let (token, next) = (self.lookahead(distance), self.lookahead(distance + 1));

        (token.kind() == first && next.kind() == second && token.range().end() == next.range().start())
            .then(|| next.range().end())
    }

    /// Whether another language's order of a type and a name follows, as in `i32 count`. Two names can also miss the
    /// colon between them, so the first one has to look like a type.
    pub(super) fn at_type_before_name(&self) -> bool {
        const TYPES: [&str; 24] = [
            "bool", "boolean", "byte", "char", "double", "f32", "f64", "float", "i128", "i16", "i32", "i64", "i8",
            "int", "isize", "long", "r32", "r64", "str", "string", "u32", "u64", "u8", "usize",
        ];

        let name = self.peek().text();

        self.at(SyntaxKind::IdentifierToken)
            && self.lookahead(1).kind() == SyntaxKind::IdentifierToken
            && (TYPES.contains(&name) || name.starts_with(char::is_uppercase))
    }

    /// Takes the end of a field or a union case. Other languages write a comma there, which gives one error in a body.
    pub(super) fn expect_member_end(&mut self) -> SyntaxToken {
        if self.at(SyntaxKind::CommaToken) {
            if self.members_end_with_comma {
                return self.consume().with_kind(SyntaxKind::SemicolonToken);
            }

            self.members_end_with_comma = true;

            return self.take_foreign_token(SyntaxKind::SemicolonToken);
        }

        if self.members_end_with_comma && self.at(SyntaxKind::CloseBraceToken) {
            return SyntaxToken::missing(SyntaxKind::SemicolonToken, self.peek().start());
        }

        self.expect(SyntaxKind::SemicolonToken)
    }

    /// Skips a parameter such as `self` or `&self`.
    pub(super) fn recover_self_parameter(&mut self, builder: &mut ParameterListSyntaxBuilder) {
        let mut distance = 0;

        while matches!(
            self.lookahead(distance).kind(),
            SyntaxKind::AmpersandToken | SyntaxKind::MutKeyword
        ) {
            distance += 1;
        }

        if self.lookahead(distance).kind() != SyntaxKind::SelfValueKeyword {
            return;
        }

        let range = self.peek().range().cover(self.lookahead(distance).range());

        self.report_foreign_form(range, DiagnosticNoteKind::UseSelfWithoutParameter);

        let mut skipped =
            self.skip_balanced_until(|_, kind| matches!(kind, SyntaxKind::CommaToken | SyntaxKind::CloseParenToken));

        if self.at(SyntaxKind::CommaToken) {
            skipped.extend(self.skip_one());
        }

        builder.push_skipped_tokens(skipped);
    }

    /// Skips a loop such as `for (let i = 0; i < 10; i += 1) { }`.
    pub(super) fn recover_counting_loop(&mut self, builder: &mut impl RecoverySyntaxSink) -> bool {
        if !self.at(SyntaxKind::ForKeyword) || self.lookahead(1).kind() != SyntaxKind::OpenParenToken {
            return false;
        }

        let starts_with_declaration = self.lookahead(2).kind() == SyntaxKind::LetKeyword
            || self.lookahead(2).kind() == SyntaxKind::IdentifierToken
                && matches!(self.lookahead(3).kind(), SyntaxKind::IdentifierToken | SyntaxKind::EqualsToken);

        if !starts_with_declaration {
            return false;
        }

        let range = self.peek().range().cover(self.lookahead(2).range());

        self.report_foreign_form(range, DiagnosticNoteKind::WriteRangeLoop);

        let skipped = self.skip_through_block();

        builder.push_skipped_tokens(skipped);

        true
    }

    /// Whether a value follows that another language reaches through a borrow, as in `*count`.
    pub(super) fn at_foreign_dereference(&self) -> bool {
        matches!(self.peek().kind(), SyntaxKind::StarToken | SyntaxKind::StarStarToken)
            && matches!(
                self.lookahead(1).kind(),
                SyntaxKind::IdentifierToken
                    | SyntaxKind::SelfValueKeyword
                    | SyntaxKind::OpenParenToken
                    | SyntaxKind::StarToken
            )
    }

    /// Skips a statement such as `*count = 1;` or `throw error;`. Each of these words is a name in Bray, where nothing
    /// that follows it here could stand.
    pub(super) fn recover_foreign_statement(&mut self, builder: &mut impl RecoverySyntaxSink) -> bool {
        let next = self.lookahead(1).kind();
        let starts_value = next == SyntaxKind::IdentifierToken || next.is_literal();

        let (note, ends_with_block) = match self.peek().text() {
            _ if self.at_foreign_dereference() => (DiagnosticNoteKind::ReachBorrowedValue, false),
            "throw" | "raise" if starts_value => (DiagnosticNoteKind::ReturnError, false),
            "defer" if starts_value => (DiagnosticNoteKind::EndWithScope, false),
            "do" if next == SyntaxKind::OpenBraceToken => (DiagnosticNoteKind::LoopWithBreak, true),
            "until" if starts_value || next == SyntaxKind::BangToken => (DiagnosticNoteKind::LoopWhileNot, true),
            "unsafe" if next == SyntaxKind::OpenBraceToken => (DiagnosticNoteKind::MarkTrustedCall, true),
            _ => return false,
        };

        let range = self.peek().range();

        self.report_foreign_form(range, note);

        let mut skipped = Vec::new();

        if ends_with_block {
            skipped.extend(self.skip_through_block());
        }

        // The condition of `do { } while ready;` follows its block.
        if !ends_with_block || (note == DiagnosticNoteKind::LoopWithBreak && self.at(SyntaxKind::WhileKeyword)) {
            skipped.extend(self.skip_balanced_until(|_, kind| {
                matches!(kind, SyntaxKind::SemicolonToken | SyntaxKind::CloseBraceToken)
            }));

            if self.at(SyntaxKind::SemicolonToken) {
                skipped.extend(self.skip_one());
            }
        }

        builder.push_skipped_tokens(skipped);

        true
    }

    /// Skips arms such as `1 => 5,` and `case 1: 5;` up to the end of a `match`.
    pub(super) fn recover_foreign_match_arms(&mut self, builder: &mut MatchBodySyntaxBuilder) -> bool {
        let Some(range) = self.foreign_match_arm_start() else {
            return false;
        };

        self.report_foreign_form(range, DiagnosticNoteKind::WriteMatchArms);

        let skipped = self.skip_balanced_until(|_, kind| kind == SyntaxKind::CloseBraceToken);

        builder.push_skipped_tokens(skipped);

        true
    }

    /// Returns the pattern of an arm and what separates it from the value in another language.
    fn foreign_match_arm_start(&self) -> Option<TextRange> {
        let start = self.peek().range();
        let mut depth = DelimiterDepth::default();
        let mut distance = 0;

        loop {
            let token = self.lookahead(distance);
            let kind = token.kind();

            if depth.is_at_root() {
                if matches!(kind, SyntaxKind::ColonToken | SyntaxKind::ArrowToken) {
                    return Some(start.cover(token.range()));
                }

                if let Some(end) = self.adjacent_at(distance, SyntaxKind::EqualsToken, SyntaxKind::GreaterToken) {
                    return Some(TextRange::new(start.start(), end));
                }
            }

            if matches!(
                kind,
                SyntaxKind::OpenBraceToken
                    | SyntaxKind::CloseBraceToken
                    | SyntaxKind::SemicolonToken
                    | SyntaxKind::EndOfFileToken
            ) {
                return None;
            }

            depth.observe_grouping(kind);
            distance += 1;
        }
    }

    /// Skips an implementation such as `impl Speaks for Dog { }`.
    pub(super) fn recover_foreign_implementation(&mut self, builder: &mut impl RecoverySyntaxSink) -> bool {
        if !self.at(SyntaxKind::ImplKeyword) {
            return false;
        }

        let mut distance = 1;

        let range = loop {
            let token = self.lookahead(distance);

            match token.kind() {
                SyntaxKind::ForKeyword => break self.peek().range().cover(token.range()),
                SyntaxKind::OpenBraceToken | SyntaxKind::SemicolonToken | SyntaxKind::EndOfFileToken => return false,
                _ => distance += 1,
            }
        };

        self.report_foreign_form(range, DiagnosticNoteKind::WriteTraitInParentheses);

        let skipped = self.skip_through_block();

        builder.push_skipped_tokens(skipped);

        true
    }

    /// Whether `[]` or a length in brackets follows a type, as in `i32[4]`.
    pub(super) fn at_array_type_suffix(&self) -> bool {
        let length = usize::from(self.lookahead(1).kind() == SyntaxKind::DecimalIntegerLiteralToken);

        self.at(SyntaxKind::OpenBracketToken) && self.lookahead(1 + length).kind() == SyntaxKind::CloseBracketToken
    }

    pub(super) fn recover_array_type_suffix(&mut self, element: TypeExpressionSyntax) -> TypeExpressionSyntax {
        let start = element.full_range().start();
        let mut builder = TypeExpressionSyntax::builder(self.syntax_source(), start);
        let bracket = self.peek().range();

        self.report_foreign_form(bracket, DiagnosticNoteKind::WriteArrayType);
        builder.push_type_expression(element);

        let mut skipped = Vec::from_iter(self.skip_one());

        skipped.extend(self.skip_balanced_until(|_, kind| kind == SyntaxKind::CloseBracketToken));
        skipped.extend(self.skip_one());
        builder.push_skipped_tokens(skipped);

        builder.build()
    }
}

#[cfg(test)]
mod tests {
    use bray_diagnostics::{DiagnosticKind, DiagnosticNoteKind};
    use bray_syntax::{SourceSyntaxNode, SyntaxText};
    use bray_testing::test_source_store;

    use crate::parser::parse_compilation_unit;

    /// Each source has one form of another language, which gives one error at that form.
    #[test]
    fn a_form_of_another_language_gives_one_error() {
        for (source, form, note) in [
            ("fn add() {}", "fn", DiagnosticNoteKind::BraySpelling),
            ("private func add() {}", "private", DiagnosticNoteKind::BraySpelling),
            ("class Dog { age: i32; }", "class", DiagnosticNoteKind::BraySpelling),
            ("enum Color { Red; Green; }", "enum", DiagnosticNoteKind::BraySpelling),
            (
                "interface Speaks { func speak(); }",
                "interface",
                DiagnosticNoteKind::BraySpelling,
            ),
            ("import std.io;", "import", DiagnosticNoteKind::BraySpelling),
            ("using std::io;", "::", DiagnosticNoteKind::BraySpelling),
            ("union Color { Red, Green }", ",", DiagnosticNoteKind::BraySpelling),
            ("struct Dog { age: i32, weight: i32, }", ",", DiagnosticNoteKind::BraySpelling),
            ("func add(): i32 { return 1; }", ":", DiagnosticNoteKind::BraySpelling),
            (
                "struct Dog { func bark(&self) {} }",
                "&self",
                DiagnosticNoteKind::UseSelfWithoutParameter,
            ),
            (
                "struct Dog { func bark(mut self, age: i32) {} }",
                "mut self",
                DiagnosticNoteKind::UseSelfWithoutParameter,
            ),
            (
                "impl Speaks for Dog { func speak() {} }",
                "impl Speaks for",
                DiagnosticNoteKind::WriteTraitInParentheses,
            ),
            ("func sum(values: i32[]) {}", "[", DiagnosticNoteKind::WriteArrayType),
            ("func sum(values: i32[4]) {}", "[", DiagnosticNoteKind::WriteArrayType),
            (
                "func add(i32 count, name: string) {}",
                "i32",
                DiagnosticNoteKind::WriteNameBeforeType,
            ),
            (
                "func f() { let x = vec![1, 2]; }",
                "vec!",
                DiagnosticNoteKind::WriteListFromArray,
            ),
            ("func f() { var count = 1; }", "var", DiagnosticNoteKind::BraySpelling),
            ("func f() { int count = 1; }", "int", DiagnosticNoteKind::WriteNameBeforeType),
            ("func f() { let count := 1; }", ":=", DiagnosticNoteKind::BraySpelling),
            ("func f() { if ready and steady {} }", "and", DiagnosticNoteKind::BraySpelling),
            (
                "func f() { if ready || not steady {} }",
                "not",
                DiagnosticNoteKind::BraySpelling,
            ),
            ("func f() { if a === b {} }", "===", DiagnosticNoteKind::BraySpelling),
            ("func f() { if a = 3 {} }", "=", DiagnosticNoteKind::CompareWithTwoEquals),
            (
                "func f() { while a && g(b) = c || d {} }",
                "=",
                DiagnosticNoteKind::CompareWithTwoEquals,
            ),
            ("func f() { assert(a = 3); }", "=", DiagnosticNoteKind::CompareWithTwoEquals),
            (
                "func f() { if a {} elif b {} else {} }",
                "elif",
                DiagnosticNoteKind::WriteElseIf,
            ),
            ("func f() { return Ok(()); }", "()", DiagnosticNoteKind::BraySpelling),
            ("func f() -> Result<(), string> {}", "()", DiagnosticNoteKind::BraySpelling),
            ("func f() -> () {}", "()", DiagnosticNoteKind::BraySpelling),
            (
                "func f() { match n { case Ok(()) {} } }",
                "()",
                DiagnosticNoteKind::BraySpelling,
            ),
            ("func f() { run(() => stop()); }", "() =>", DiagnosticNoteKind::WriteLambda),
            ("func f() { count++; }", "++", DiagnosticNoteKind::WriteStepByOne),
            ("func f() { count--; }", "--", DiagnosticNoteKind::WriteStepByOne),
            ("func f() { *count = 1; }", "*", DiagnosticNoteKind::ReachBorrowedValue),
            ("func f() { **count += 1; }", "**", DiagnosticNoteKind::ReachBorrowedValue),
            ("func f() { g(2 * *count, 1); }", "*", DiagnosticNoteKind::ReachBorrowedValue),
            ("func f() { let x = *self.count; }", "*", DiagnosticNoteKind::ReachBorrowedValue),
            ("func f() { for i in 1..=3 {} }", "..=", DiagnosticNoteKind::WriteRangeBeforeEnd),
            (
                "func f() { let x = ready ? 1 : 2; }",
                "?",
                DiagnosticNoteKind::WriteConditionalValue,
            ),
            ("func f() { let x = value!; }", "!", DiagnosticNoteKind::UnwrapNullable),
            ("func f() { count := 1; }", ":=", DiagnosticNoteKind::WriteLet),
            ("func f() { std::io::flush(); }", "::", DiagnosticNoteKind::BraySpelling),
            ("func f() { throw \"late\"; }", "throw", DiagnosticNoteKind::ReturnError),
            ("func f() { defer close(file); }", "defer", DiagnosticNoteKind::EndWithScope),
            ("func f() { do { g(); } while ready; }", "do", DiagnosticNoteKind::LoopWithBreak),
            ("func f() { until ready { g(); } }", "until", DiagnosticNoteKind::LoopWhileNot),
            ("func f() { unsafe { g(); } }", "unsafe", DiagnosticNoteKind::MarkTrustedCall),
            (
                "func f() { let x = a if ready else b; }",
                "if",
                DiagnosticNoteKind::WriteConditionalValue,
            ),
            (
                "func f() { panic_with!(value); }",
                "!",
                DiagnosticNoteKind::CallWithoutExclamationMark,
            ),
            (
                "func f() { println!(\"{}\", value); }",
                "println!",
                DiagnosticNoteKind::PrintWithFunction,
            ),
            (
                "func f() { let x = new Dog(3); }",
                "new",
                DiagnosticNoteKind::ConstructWithoutNew,
            ),
            ("func f() { let x = Dog { age: 3 }; }", ":", DiagnosticNoteKind::BraySpelling),
            ("func f() { sort(|a, b| a < b); }", "|", DiagnosticNoteKind::WriteLambda),
            ("func f() { run(|| stop()); }", "||", DiagnosticNoteKind::WriteLambda),
            (
                "func f() { sort((a, b) => a < b); }",
                "(a, b) =>",
                DiagnosticNoteKind::WriteLambda,
            ),
            ("func f() { for i, x in items {} }", "i,", DiagnosticNoteKind::WriteLoopPattern),
            (
                "func f() { for (let i = 0; i < 3; i += 1) { g(i); } }",
                "for (let",
                DiagnosticNoteKind::WriteRangeLoop,
            ),
            (
                "func f() { match n { 1 => 5, _ => 6 } }",
                "1 =>",
                DiagnosticNoteKind::WriteMatchArms,
            ),
            (
                "func f() { match n { case 1: 5; case 2: 6; } }",
                "case 1:",
                DiagnosticNoteKind::WriteMatchArms,
            ),
            (
                "func f() { match n { case 1..3 {} } }",
                "..",
                DiagnosticNoteKind::GuardPatternRange,
            ),
            (
                "func f() { switch (n) { case 1 {} } }",
                "switch",
                DiagnosticNoteKind::BraySpelling,
            ),
        ] {
            let text = format!("module app; {source} func after() {{}}");
            let sources = test_source_store([text.as_str()]);
            let result = parse_compilation_unit(&sources);
            let unit = &result.syntax_tree().root().source_units()[0];

            assert_eq!(unit.full_text(), text);

            let errors = result.diagnostics().iter().collect::<Vec<_>>();

            let [error] = errors.as_slice() else {
                panic!("expected one error for {source}: {errors:?}");
            };

            let span = error.primary_span().expect("a syntax error has a place");

            bray_testing::assert_goal_state_diagnostic_kind(result.diagnostics(), DiagnosticKind::SyntaxForeignForm);

            assert_eq!(span.resolve(unit.source()).range().slice_str(&text), Some(form), "{source}");
            assert_eq!(error.notes()[0].kind(), note, "{source}");
        }
    }

    #[test]
    fn words_of_other_languages_stay_names_where_bray_has_a_name() {
        for source in [
            "func and(pos not: i32) -> i32 { return not; }",
            "struct class { enum: i32; fn: bool; }",
            "func f() { let var = and(or); var = use + import; not(var); new(var); switch(var); }",
            "func f() { if ready {} elif(ready); }",
        ] {
            let sources = test_source_store([format!("module app; {source}")]);
            let result = parse_compilation_unit(&sources);

            assert!(result.diagnostics().is_empty(), "{source}: {:?}", result.diagnostics());
        }
    }
}
