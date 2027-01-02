//! Lexer and parser for Bray source text.

#![forbid(unsafe_code)]

mod cursor;
mod diagnostic;
mod lexer;
mod parentheses;
mod parser;

#[cfg(test)]
mod test_support;

pub use lexer::{LexResult, LexerTokenSource, lex_source_unit};
pub use parentheses::{ParenthesesUse, UnnecessaryParentheses, remove_parentheses, unnecessary_parentheses};
pub use parser::{
    DeclarationFragmentContext, DeclarationFragmentSyntax, DeclarationFragmentSyntaxResult, RunParts,
    SourceUnitSyntaxResult, SyntaxTreeResult, TypeExpressionFragmentSyntaxResult, parse_compilation_unit,
    parse_declaration_fragment, parse_source_unit, parse_source_unit_in_parts, parse_type_expression_fragment,
};
