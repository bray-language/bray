use bray_diagnostics::DiagnosticNoteKind;
use bray_source::TextRange;
use bray_syntax::{ExpressionSyntax, PrimaryExpressionSyntax, SyntaxKind, SyntaxToken, UnitExpressionSyntax};

use crate::parser::state::Parser;

use super::grammar::at_primary_hard_boundary;

/// What Rust calls its ways to print.
const PRINTING_MACROS: [&str; 5] = ["dbg", "eprint", "eprintln", "print", "println"];

/// What another language writes after an operand.
#[derive(Clone, Copy)]
enum ForeignSuffix {
    /// A form that leaves the operand as it is, such as `!` or `++`, and how many tokens it has.
    Ignored(usize),
    /// A form that makes something else of the operand, such as `? 1 : 2`.
    Whole,
}

impl Parser {
    /// Reports and skips what another language writes after an operand. Returns the expression without it, and whether
    /// the expression ends there.
    pub(super) fn recover_foreign_suffix(
        &mut self,
        expression: ExpressionSyntax,
        at_boundary: &mut dyn FnMut(&mut Parser) -> bool,
    ) -> (ExpressionSyntax, bool) {
        let Some((suffix, range, note)) = self.foreign_suffix(&expression) else {
            return (expression, false);
        };

        self.report_foreign_form(range, note);

        let start = expression.full_range().start();

        match suffix {
            ForeignSuffix::Ignored(tokens) => {
                let mut builder = ExpressionSyntax::builder(self.syntax_source(), start);
                let skipped = (0..tokens).filter_map(|_| self.skip_one()).collect::<Vec<_>>();

                builder.push_expression(expression);
                builder.push_skipped_tokens(skipped);

                (builder.build(), false)
            }
            ForeignSuffix::Whole => {
                let skipped = expression.tokens().filter(|token| !token.is_missing()).collect::<Vec<_>>();

                (self.skipped_expression(skipped, at_boundary), true)
            }
        }
    }

    fn foreign_suffix(&self, expression: &ExpressionSyntax) -> Option<(ForeignSuffix, TextRange, DiagnosticNoteKind)> {
        let token = self.peek();
        let next = self.lookahead(1);

        let suffix = match token.kind() {
            SyntaxKind::BangToken
                if next.kind() == SyntaxKind::OpenParenToken
                    && expression.tokens().all(|token| PRINTING_MACROS.contains(&token.text())) =>
            {
                (
                    ForeignSuffix::Whole,
                    expression.range().cover(token.range()),
                    DiagnosticNoteKind::PrintWithFunction,
                )
            }
            SyntaxKind::BangToken if next.kind() == SyntaxKind::OpenParenToken => (
                ForeignSuffix::Ignored(1),
                token.range(),
                DiagnosticNoteKind::CallWithoutExclamationMark,
            ),
            SyntaxKind::BangToken if next.kind() == SyntaxKind::OpenBracketToken => (
                ForeignSuffix::Whole,
                expression.range().cover(token.range()),
                DiagnosticNoteKind::WriteListFromArray,
            ),
            SyntaxKind::BangToken => (ForeignSuffix::Ignored(1), token.range(), DiagnosticNoteKind::UnwrapNullable),
            SyntaxKind::PlusToken => {
                let end = self.end_of_adjacent(SyntaxKind::PlusToken, SyntaxKind::PlusToken)?;

                (
                    ForeignSuffix::Ignored(2),
                    TextRange::new(token.range().start(), end),
                    DiagnosticNoteKind::WriteStepByOne,
                )
            }
            SyntaxKind::MinusToken if at_primary_hard_boundary(self.lookahead(2).kind()) => {
                let end = self.end_of_adjacent(SyntaxKind::MinusToken, SyntaxKind::MinusToken)?;

                (
                    ForeignSuffix::Ignored(2),
                    TextRange::new(token.range().start(), end),
                    DiagnosticNoteKind::WriteStepByOne,
                )
            }
            SyntaxKind::EqualsToken => {
                let end = self.end_of_adjacent(SyntaxKind::EqualsToken, SyntaxKind::GreaterToken)?;

                (
                    ForeignSuffix::Whole,
                    TextRange::new(expression.range().start(), end),
                    DiagnosticNoteKind::WriteLambda,
                )
            }
            SyntaxKind::IfKeyword if self.at_trailing_condition() => {
                (ForeignSuffix::Whole, token.range(), DiagnosticNoteKind::WriteConditionalValue)
            }
            // Nothing that starts a value can follow the `?` of Bray.
            SyntaxKind::QuestionToken
                if next.kind().is_literal()
                    || matches!(
                        next.kind(),
                        SyntaxKind::IdentifierToken
                            | SyntaxKind::SelfValueKeyword
                            | SyntaxKind::NoneKeyword
                            | SyntaxKind::TrueKeyword
                            | SyntaxKind::FalseKeyword
                    ) =>
            {
                (ForeignSuffix::Whole, token.range(), DiagnosticNoteKind::WriteConditionalValue)
            }
            _ => return None,
        };

        Some(suffix)
    }

    /// Whether an `if` belongs to a value before it, as in `1 if ready else 2`. Otherwise the `;` before it is missing.
    fn at_trailing_condition(&self) -> bool {
        let mut distance = 1;

        loop {
            match self.lookahead(distance).kind() {
                SyntaxKind::ElseKeyword => return true,
                SyntaxKind::OpenBraceToken
                | SyntaxKind::CloseBraceToken
                | SyntaxKind::SemicolonToken
                | SyntaxKind::EndOfFileToken => return false,
                _ => distance += 1,
            }
        }
    }

    /// Skips a condition such as `count = 3`, which means to compare.
    pub(super) fn recover_assigning_condition(
        &mut self,
        condition: ExpressionSyntax,
        at_boundary: &mut dyn FnMut(&mut Parser) -> bool,
    ) -> ExpressionSyntax {
        if !self.at(SyntaxKind::EqualsToken) {
            return condition;
        }

        let range = self.peek().range();

        self.report_foreign_form(range, DiagnosticNoteKind::CompareWithTwoEquals);

        let skipped = condition.tokens().filter(|token| !token.is_missing()).collect();

        self.skipped_expression(skipped, at_boundary)
    }

    /// Parses `()` as a value, or skips a function such as `() => stop()`.
    pub(super) fn parse_foreign_parentheses(
        &mut self,
        at_boundary: &mut dyn FnMut(&mut Parser) -> bool,
    ) -> PrimaryExpressionSyntax {
        let start = self.peek().full_range().start();

        if !self.at_foreign_unit() {
            let range = self.peek().range().cover(self.lookahead(3).range());

            self.report_foreign_form(range, DiagnosticNoteKind::WriteLambda);

            return self.skipped_primary(Vec::new(), at_boundary);
        }

        let (skipped, keyword) = self.take_foreign_unit(SyntaxKind::UnitKeyword);

        let mut unit = UnitExpressionSyntax::builder(self.syntax_source(), keyword.full_range().start());
        let mut primary = PrimaryExpressionSyntax::builder(self.syntax_source(), start);

        unit.push_unit_keyword(keyword);
        primary.push_skipped_tokens(skipped);
        primary.push_unit_expression(unit.build());

        primary.build()
    }

    /// Skips a function such as `|a, b| a + b`.
    pub(super) fn parse_foreign_lambda(
        &mut self,
        at_boundary: &mut dyn FnMut(&mut Parser) -> bool,
    ) -> PrimaryExpressionSyntax {
        let range = self.peek().range();
        let has_parameters = self.at(SyntaxKind::PipeToken);

        self.report_foreign_form(range, DiagnosticNoteKind::WriteLambda);

        let mut skipped = Vec::from_iter(self.skip_one());

        if has_parameters {
            skipped.extend(self.skip_balanced_until(|_, kind| {
                matches!(
                    kind,
                    SyntaxKind::PipeToken | SyntaxKind::SemicolonToken | SyntaxKind::CloseBraceToken
                )
            }));

            if self.at(SyntaxKind::PipeToken) {
                skipped.extend(self.skip_one());
            }
        }

        self.skipped_primary(skipped, at_boundary)
    }

    fn skipped_expression(
        &mut self,
        skipped: Vec<SyntaxToken>,
        at_boundary: &mut dyn FnMut(&mut Parser) -> bool,
    ) -> ExpressionSyntax {
        let primary = self.skipped_primary(skipped, at_boundary);

        self.primary_to_expression(primary)
    }

    /// Returns an expression that skips these tokens and the rest of the expression.
    pub(super) fn skipped_primary(
        &mut self,
        mut skipped: Vec<SyntaxToken>,
        at_boundary: &mut dyn FnMut(&mut Parser) -> bool,
    ) -> PrimaryExpressionSyntax {
        let start = skipped
            .first()
            .map_or_else(|| self.peek().full_range().start(), |token| token.full_range().start());

        let mut builder = PrimaryExpressionSyntax::builder(self.syntax_source(), start);

        skipped.extend(self.skip_balanced_until(|parser, kind| at_primary_hard_boundary(kind) || at_boundary(parser)));
        builder.push_skipped_tokens(skipped);

        builder.build()
    }
}
