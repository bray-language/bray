mod diagnostic;
mod foreign;
mod literal;
mod scanner;
mod stream;
mod template;
mod text;
mod token_source;
mod trivia;

pub use stream::{LexResult, lex_source_unit};
pub use token_source::LexerTokenSource;
