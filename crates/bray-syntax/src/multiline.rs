use std::ops::Range;

/// The delimiter at both ends of a string literal over several lines.
pub const MULTILINE_STRING_QUOTES: &str = "\"\"\"";

/// Why the text between the quotes of a string literal over several lines doesn't have the required layout.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MultilineStringErrorKind {
    /// Something other than a line break follows the opening quotes.
    TextAfterOpeningQuotes,
    /// Something other than spaces and tabs stands before the closing quotes on their line.
    TextBeforeClosingQuotes,
    /// A line doesn't start with the spaces and tabs that stand before the closing quotes.
    MissingIndentation,
}

/// The first part of a string literal over several lines that doesn't have the required layout.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MultilineStringError {
    kind: MultilineStringErrorKind,
    range: Range<usize>,
}

impl MultilineStringError {
    /// Returns what is wrong with the layout.
    pub const fn kind(&self) -> MultilineStringErrorKind {
        self.kind
    }

    /// Returns the byte range of the wrong part, measured from the end of the opening quotes.
    pub const fn range(&self) -> &Range<usize> {
        &self.range
    }
}

/// How the text of a string or template literal over several lines is laid out in the source.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MultilineStringLayout {
    lines: Vec<Range<usize>>,
    indentation: usize,
}

impl MultilineStringLayout {
    /// Reads the layout of `content`, the source between the quotes. Each value of a template literal stands at one of
    /// `values`, braces included. A line break within a value doesn't end a line of the text.
    pub fn new(content: &str, values: &[Range<usize>]) -> Result<Self, MultilineStringError> {
        let mut lines = Vec::new();
        let mut start = 0;

        for (line_break, _) in content.match_indices('\n') {
            if values.iter().any(|value| value.contains(&line_break)) {
                continue;
            }

            let end = start + without_carriage_return(&content[start..line_break]).len();

            lines.push(start..end);

            start = line_break + 1;
        }

        // The lexer reports a carriage return on its own.
        let last = start..start + without_carriage_return(&content[start..]).len();

        match lines.first() {
            Some(first) if first.is_empty() => {}
            first => {
                return Err(MultilineStringError {
                    kind: MultilineStringErrorKind::TextAfterOpeningQuotes,
                    range: first.cloned().unwrap_or(last),
                });
            }
        }

        lines.remove(0);

        let indentation = &content[last.clone()];

        if !is_blank(indentation) {
            return Err(MultilineStringError {
                kind: MultilineStringErrorKind::TextBeforeClosingQuotes,
                range: last,
            });
        }

        for line in &mut lines {
            let text = &content[line.clone()];

            if is_blank(text) {
                line.end = line.start;
            } else if text.starts_with(indentation) {
                line.start += indentation.len();
            } else {
                return Err(MultilineStringError {
                    kind: MultilineStringErrorKind::MissingIndentation,
                    range: line.clone(),
                });
            }
        }

        Ok(Self { lines, indentation: indentation.len() })
    }

    /// Returns what each line contributes to the text, as byte ranges of the content. The ranges hold escapes as the
    /// source spells them.
    pub fn lines(&self) -> &[Range<usize>] {
        &self.lines
    }

    /// Returns how many bytes of spaces and tabs start each line that isn't blank.
    pub const fn indentation(&self) -> usize {
        self.indentation
    }
}

/// Returns what each line contributes to a piece of text of a template literal over several lines, as byte ranges of the
/// piece. The piece starts behind the indentation of its first line.
pub fn template_text_lines(piece: &str, indentation: usize) -> impl Iterator<Item = Range<usize>> + '_ {
    let mut lines = piece.split('\n').peekable();
    let mut start = 0;
    let mut stripped = 0;

    std::iter::from_fn(move || {
        let line = lines.next()?;
        let text = without_carriage_return(line);

        // Only a line that ends within the piece can be blank, because a value follows the end of the piece.
        let skipped = if lines.peek().is_some() && is_blank(text) {
            text.len()
        } else {
            stripped.min(text.len())
        };

        let range = start + skipped..start + text.len();

        start += line.len() + 1;
        stripped = indentation;

        Some(range)
    })
}

fn without_carriage_return(line: &str) -> &str {
    line.strip_suffix('\r').unwrap_or(line)
}

fn is_blank(line: &str) -> bool {
    line.bytes().all(|byte| matches!(byte, b' ' | b'\t'))
}

#[cfg(test)]
mod tests {
    use super::{MultilineStringErrorKind, MultilineStringLayout, template_text_lines};

    #[test]
    fn lines_leave_out_the_indentation_and_the_outer_line_breaks() {
        for (content, expected) in [
            ("\n    ", &[] as &[&str]),
            ("\n    first\n    ", &["first"]),
            ("\n    first\n      second\n\n  \n    ", &["first", "  second", "", ""]),
            ("\r\n\tfirst\r\n\t\r\n\t", &["first", ""]),
            ("\nfirst\n", &["first"]),
            ("\n    \"\" \\\"\"\" \n    ", &["\"\" \\\"\"\" "]),
        ] {
            let layout = MultilineStringLayout::new(content, &[]).expect("the layout is valid");

            let lines = layout.lines().iter().map(|line| &content[line.clone()]).collect::<Vec<_>>();

            assert_eq!(lines, expected, "{content:?}");
        }
    }

    #[test]
    fn a_wrong_layout_names_the_first_wrong_part() {
        for (content, kind, part) in [
            ("", MultilineStringErrorKind::TextAfterOpeningQuotes, ""),
            ("one", MultilineStringErrorKind::TextAfterOpeningQuotes, "one"),
            ("  \n  ", MultilineStringErrorKind::TextAfterOpeningQuotes, "  "),
            ("\n  one", MultilineStringErrorKind::TextBeforeClosingQuotes, "  one"),
            (
                "\n    one\n  two\n three\n    ",
                MultilineStringErrorKind::MissingIndentation,
                "  two",
            ),
            ("\n\tone\n    ", MultilineStringErrorKind::MissingIndentation, "\tone"),
        ] {
            let error = MultilineStringLayout::new(content, &[]).expect_err("the layout is wrong");

            assert_eq!((error.kind(), &content[error.range().clone()]), (kind, part), "{content:?}");
        }
    }

    #[test]
    fn a_line_break_within_a_value_ends_no_line_of_the_text() {
        let content = "\n    a {b(\n1)} c\n    d\n    ";
        let start = content.find('{').expect("the content has a value");
        let value = start..content.find('}').expect("the content has a value") + 1;

        let layout = MultilineStringLayout::new(content, std::slice::from_ref(&value)).expect("the layout is valid");
        let lines = layout.lines().iter().map(|line| &content[line.clone()]).collect::<Vec<_>>();

        assert_eq!((lines.as_slice(), layout.indentation()), (["a {b(\n1)} c", "d"].as_slice(), 4));
    }

    #[test]
    fn a_piece_of_text_leaves_out_the_indentation_after_its_line_breaks() {
        for (piece, expected) in [
            ("", &[""] as &[&str]),
            ("one ", &["one "]),
            ("  one\n    two\n      ", &["  one", "two", "  "]),
            ("\r\n  \r\n    one", &["", "", "one"]),
            // A blank line can be shorter than the indentation.
            ("one\n  ", &["one", ""]),
        ] {
            let lines = template_text_lines(piece, 4).map(|line| &piece[line]).collect::<Vec<_>>();

            assert_eq!(lines, expected, "{piece:?}");
        }
    }
}
