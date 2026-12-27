use std::num::NonZeroU32;

use bray_diagnostics::DiagnosticBag;
use bray_source::{SourceSnapshot, TextRange, TextSize};
use bray_syntax::SyntaxKind;

use super::diagnostic;
use super::text::{ScannedItem, character_len_at, text_size_from_usize, text_size_to_usize, token_text};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum TriviaPosition {
    Leading,
    /// Trivia after a token ends with the first item that contains a line break.
    Trailing,
}

/// The trivia on one side of a token.
///
/// Most tokens have at most one trivia on a side, so that needs no allocation.
#[derive(Default)]
pub(super) struct ScannedTrivia {
    first: Option<ScannedItem>,
    others: Vec<ScannedItem>,
}

impl ScannedTrivia {
    /// Returns where the last trivia ends, if there is one.
    pub(super) fn end(&self) -> Option<TextSize> {
        self.others.last().copied().or(self.first).map(|trivia| trivia.range.end())
    }

    fn push(&mut self, trivia: ScannedItem) {
        if self.first.is_none() {
            self.first = Some(trivia);
        } else {
            self.others.push(trivia);
        }
    }

    /// Returns the kind and the text of each trivia.
    pub(super) fn texts(self, snapshot: &SourceSnapshot) -> impl Iterator<Item = (SyntaxKind, &str)> {
        self.first
            .into_iter()
            .chain(self.others)
            .map(|trivia| (trivia.kind, token_text(snapshot, trivia.range)))
    }
}

/// Scans the whitespace and comments from `start` and adds what is wrong with them to `diagnostics`.
pub(super) fn scan_trivia(
    snapshot: &SourceSnapshot,
    start: TextSize,
    position: TriviaPosition,
    diagnostics: &mut DiagnosticBag,
) -> ScannedTrivia {
    let mut trivia = ScannedTrivia::default();
    let mut cursor = start;

    while let Some(item) = scan_trivia_at(snapshot, cursor, position, diagnostics) {
        cursor = item.trivia.range.end();
        trivia.push(item.trivia);

        if position == TriviaPosition::Trailing && item.contains_line_break {
            break;
        }
    }

    trivia
}

struct TriviaItem {
    trivia: ScannedItem,
    contains_line_break: bool,
}

fn scan_trivia_at(
    snapshot: &SourceSnapshot,
    start: TextSize,
    position: TriviaPosition,
    diagnostics: &mut DiagnosticBag,
) -> Option<TriviaItem> {
    let bytes = snapshot.bytes();
    let start_index = text_size_to_usize(start);

    match bytes.get(start_index).copied()? {
        b' ' | b'\t' | b'\n' => Some(scan_whitespace_trivia(snapshot, start, position)),
        b'\r' if bytes.get(start_index + 1).copied() == Some(b'\n') => {
            Some(scan_whitespace_trivia(snapshot, start, position))
        }
        b'/' if bytes.get(start_index + 1).copied() == Some(b'/') => Some(scan_line_comment_trivia(snapshot, start)),
        b'/' if bytes.get(start_index + 1).copied() == Some(b'*') => {
            Some(scan_block_comment_trivia(snapshot, start, diagnostics))
        }
        _ => None,
    }
}

fn scan_whitespace_trivia(snapshot: &SourceSnapshot, start: TextSize, position: TriviaPosition) -> TriviaItem {
    let bytes = snapshot.bytes();

    let mut index = text_size_to_usize(start);
    let mut contains_line_break = false;

    while let Some(byte) = bytes.get(index).copied() {
        match byte {
            b' ' | b'\t' => index += 1,
            b'\n' => {
                index += 1;
                contains_line_break = true;

                if position == TriviaPosition::Trailing {
                    break;
                }
            }
            b'\r' if bytes.get(index + 1).copied() == Some(b'\n') => {
                index += 2;
                contains_line_break = true;

                if position == TriviaPosition::Trailing {
                    break;
                }
            }
            _ => break,
        }
    }

    make_trivia_item(
        SyntaxKind::WhitespaceTrivia,
        start,
        text_size_from_usize(index),
        contains_line_break,
    )
}

fn scan_line_comment_trivia(snapshot: &SourceSnapshot, start: TextSize) -> TriviaItem {
    let bytes = snapshot.bytes();

    let mut index = text_size_to_usize(start) + 2;

    while let Some(byte) = bytes.get(index).copied() {
        match byte {
            b'\n' | b'\r' => break,
            _ => index += 1,
        }
    }

    let kind = if starts_with(snapshot, start, "///") {
        SyntaxKind::DocumentationLineCommentTrivia
    } else {
        SyntaxKind::LineCommentTrivia
    };

    make_trivia_item(kind, start, text_size_from_usize(index), false)
}

fn scan_block_comment_trivia(
    snapshot: &SourceSnapshot,
    start: TextSize,
    diagnostics: &mut DiagnosticBag,
) -> TriviaItem {
    let bytes = snapshot.bytes();

    let mut index = text_size_to_usize(start) + 2;
    let mut depth = 1_u32;
    let mut contains_line_break = false;

    while index < bytes.len() {
        if bytes.get(index).copied() == Some(b'\n') {
            contains_line_break = true;
            index += 1;

            continue;
        }

        if bytes.get(index).copied() == Some(b'\r') && bytes.get(index + 1).copied() == Some(b'\n') {
            contains_line_break = true;
            index += 2;

            continue;
        }

        if bytes.get(index).copied() == Some(b'/') && bytes.get(index + 1).copied() == Some(b'*') {
            depth += 1;
            index += 2;

            continue;
        }

        if bytes.get(index).copied() == Some(b'*') && bytes.get(index + 1).copied() == Some(b'/') {
            depth -= 1;
            index += 2;

            if depth == 0 {
                break;
            }

            continue;
        }

        index += next_utf8_character_len(snapshot, text_size_from_usize(index));
    }

    let kind = if starts_with(snapshot, start, "/**") {
        SyntaxKind::DocumentationBlockCommentTrivia
    } else {
        SyntaxKind::BlockCommentTrivia
    };

    let end = text_size_from_usize(index);

    if let Some(remaining_depth) = NonZeroU32::new(depth) {
        diagnostics.add(diagnostic::unterminated_block_comment(
            snapshot,
            TextRange::new(start, end),
            remaining_depth,
        ));
    }

    make_trivia_item(kind, start, end, contains_line_break)
}

fn make_trivia_item(kind: SyntaxKind, start: TextSize, end: TextSize, contains_line_break: bool) -> TriviaItem {
    TriviaItem {
        trivia: ScannedItem { kind, range: TextRange::new(start, end) },
        contains_line_break,
    }
}

fn starts_with(snapshot: &SourceSnapshot, start: TextSize, text: &str) -> bool {
    let start_index = text_size_to_usize(start);

    match snapshot.text().get(start_index..) {
        Some(source_text) => source_text.starts_with(text),
        None => panic!("lexer cursor is not on a UTF-8 boundary"),
    }
}

fn next_utf8_character_len(snapshot: &SourceSnapshot, start: TextSize) -> usize {
    let start_index = text_size_to_usize(start);

    match character_len_at(snapshot, start_index) {
        Some(character_len) => character_len,
        None if start == snapshot.text_len() => 0,
        None => panic!("lexer cursor is not on a UTF-8 boundary"),
    }
}
