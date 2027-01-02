use std::collections::HashMap;
use std::sync::OnceLock;

use bray_syntax::{SourceUnitSyntax, SourceUnitSyntaxBuilder, SyntaxKind, SyntaxToken};

use super::state::Parser;

/// About how many tokens a piece of a source has.
///
/// This only chooses between two correct ways to read a source. Reading a piece takes several times longer than starting
/// a thread for it, and a source that is long enough to matter has more pieces than a machine has free threads.
const PIECE_TOKENS: usize = 4_096;

/// Calls a function once with each index below a length, in any order and on any threads, and waits for all calls.
pub type RunParts<'run> = &'run dyn Fn(usize, &(dyn Fn(usize) + Send + Sync));

/// The module items of one piece of a source, which were read before the parser got there.
struct ParsedPiece {
    items: SourceUnitSyntaxBuilder,
    /// The position of the first token after the items.
    end: usize,
}

/// Pieces of a source by the position of their first token.
///
/// What the parser reads from a place on depends only on the tokens when no error came right before. So a piece without
/// an error holds what the parser would read there itself, if it gets to exactly that place.
#[derive(Default)]
pub(super) struct ParsedPieces(HashMap<usize, ParsedPiece>);

impl ParsedPieces {
    /// Reads the pieces of a source that is long enough to have several.
    pub(super) fn read(parser: &Parser, run: RunParts<'_>) -> Self {
        let starts = piece_starts(parser.cursor.tokens());

        if starts.len() < 2 {
            return Self::default();
        }

        let pieces = starts.iter().map(|_| OnceLock::new()).collect::<Vec<_>>();

        run(starts.len(), &|index| {
            pieces[index].get_or_init(|| {
                let end = starts.get(index + 1).copied();

                parser.at_token(starts[index]).parse_piece(end)
            });
        });

        let pieces = starts.into_iter().zip(pieces).filter_map(|(start, piece)| {
            let piece = piece.into_inner().expect("every piece of a source is read");

            Some((start, piece?))
        });

        Self(pieces.collect())
    }
}

impl Parser {
    /// Reads module items until one ends at the end of a piece or after it. Returns nothing when there is an error.
    fn parse_piece(mut self, end: Option<usize>) -> Option<ParsedPiece> {
        let mut items = SourceUnitSyntax::builder(self.syntax_source());

        while self.at_source_unit_item() && end.is_none_or(|end| self.cursor.position().is_none_or(|next| next < end)) {
            self.parse_source_unit_item(&mut items);
        }

        let end = self.cursor.position().filter(|_| !self.cursor.is_recovering())?;

        self.finish().is_empty().then_some(ParsedPiece { items, end })
    }

    /// Takes over the items of the piece that starts here. Returns whether there is one.
    pub(super) fn take_piece(&mut self, pieces: &mut ParsedPieces, builder: &mut SourceUnitSyntaxBuilder) -> bool {
        if self.cursor.is_recovering() {
            return false;
        }

        let Some(piece) = self.cursor.position().and_then(|start| pieces.0.remove(&start)) else {
            return false;
        };

        builder.append(piece.items);
        self.cursor.skip_to(piece.end);

        true
    }
}

/// Returns where each piece of a source starts. A piece starts where a module item can, after a semicolon or a closing
/// brace that lies in no other delimiters.
fn piece_starts(tokens: &[SyntaxToken]) -> Vec<usize> {
    let mut starts = Vec::<usize>::new();
    let mut depth = 0_usize;

    for (position, token) in tokens.iter().enumerate() {
        match token.kind() {
            SyntaxKind::OpenBraceToken | SyntaxKind::OpenParenToken | SyntaxKind::OpenBracketToken => depth += 1,
            SyntaxKind::CloseBraceToken | SyntaxKind::CloseParenToken | SyntaxKind::CloseBracketToken => {
                depth = depth.saturating_sub(1);
            }
            _ => {}
        }

        let ends_item = depth == 0 && matches!(token.kind(), SyntaxKind::SemicolonToken | SyntaxKind::CloseBraceToken);

        if ends_item && starts.last().is_none_or(|start| position - start >= PIECE_TOKENS) {
            starts.push(position + 1);
        }
    }

    starts
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use bray_source::SourceSnapshot;
    use bray_testing::test_source_snapshot;

    use super::{PIECE_TOKENS, ParsedPieces};
    use crate::parser::state::Parser;
    use crate::{parse_source_unit, parse_source_unit_in_parts};

    /// Returns a source with several pieces, and `damage` instead of its middle declaration.
    fn long_source(damage: &str) -> SourceSnapshot {
        let declarations = PIECE_TOKENS / 3;
        let mut text = String::from("module long;\n\nusing std.text;\n\n");

        for index in 0..declarations {
            if index == declarations / 2 {
                text.push_str(damage);
            } else {
                text.push_str(&format!(
                    "/// Adds {index}.\nfunc add_{index}(pos value: u32) -> u32 {{\n    return value + {index};\n}}\n\n"
                ));
            }
        }

        test_source_snapshot(&text)
    }

    /// Reads the parts backwards, which no order of the calls may change.
    fn run_backwards(parts: usize, parse: &(dyn Fn(usize) + Send + Sync)) {
        (0..parts).rev().for_each(parse);
    }

    #[test]
    fn a_long_source_is_read_in_pieces_that_the_parser_takes_over() {
        let source = long_source("struct Middle { value: u32; }\n");
        let mut parser = Parser::new(source.clone());
        let mut pieces = ParsedPieces::read(&parser, &run_backwards);

        assert!(pieces.0.len() > 2, "actual: {}", pieces.0.len());

        let mut first = pieces.0.keys().copied().min();

        while let Some(start) = first {
            parser.cursor.skip_to(start);

            let mut builder = bray_syntax::SourceUnitSyntax::builder(source.clone());

            assert!(parser.take_piece(&mut pieces, &mut builder));

            first = pieces.0.keys().copied().min();

            assert_eq!(parser.cursor.position(), first.or(Some(parser.cursor.tokens().len() - 1)));
        }
    }

    #[test]
    fn pieces_change_neither_the_syntax_nor_the_errors() {
        for damage in [
            "struct Middle { value: u32; }\n",
            "func broken( {\n",
            "func broken() {\n",
            "}\n",
            "} } ) ]\n",
            "func broken() { ); let value = 1; }\n",
            "func broken() -> u32 { return 1 }\n",
            "func broken() { return a < b == c; }\n",
            "return 1;\n",
            "struct Middle { value: List<List<u32>>; }\n",
            "module inner { func inside() {} }\n",
            "module inner;\n",
            "const text: string = \"open;\n",
            "/* open\n",
            "\u{1}\n",
            ";;;\n",
            "== < 1;\n",
        ] {
            let source = long_source(damage);
            let in_parts = parse_source_unit_in_parts(&source, &run_backwards);

            assert_eq!(in_parts, parse_source_unit(&source), "{damage}");
        }
    }

    #[test]
    fn a_short_source_has_no_pieces() {
        let short = test_source_snapshot("module short;\n\nfunc main() {}\n");
        let calls = Cell::new(0);

        parse_source_unit_in_parts(&short, &|_, _| {
            calls.set(calls.get() + 1);
        });

        assert_eq!(calls.get(), 0);
    }
}
