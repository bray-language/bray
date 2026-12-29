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

/// Returns what each line contributes to a string literal over several lines, as byte ranges of `content`, the text
/// between the quotes. The ranges hold escapes as the source spells them.
pub fn multiline_string_lines(content: &str) -> Result<Vec<Range<usize>>, MultilineStringError> {
    let mut lines = line_ranges(content);

    let first = lines.next().expect("a text has a first line");

    if !first.is_empty() || first.end == content.len() {
        return Err(MultilineStringError {
            kind: MultilineStringErrorKind::TextAfterOpeningQuotes,
            range: first,
        });
    }

    let mut lines = lines.collect::<Vec<_>>();
    let last = lines.pop().expect("a line follows each line break");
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
            line.start = line.end;
        } else if text.starts_with(indentation) {
            line.start += indentation.len();
        } else {
            return Err(MultilineStringError {
                kind: MultilineStringErrorKind::MissingIndentation,
                range: line.clone(),
            });
        }
    }

    Ok(lines)
}

/// Returns the ranges of the lines of a text without their line breaks.
fn line_ranges(text: &str) -> impl Iterator<Item = Range<usize>> {
    let mut start = 0;

    text.split('\n').map(move |line| {
        let end = start + line.strip_suffix('\r').unwrap_or(line).len();
        let range = start..end;

        start += line.len() + 1;

        range
    })
}

fn is_blank(line: &str) -> bool {
    line.bytes().all(|byte| matches!(byte, b' ' | b'\t'))
}

#[cfg(test)]
mod tests {
    use super::{MultilineStringErrorKind, multiline_string_lines};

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
            let lines = multiline_string_lines(content).expect("the layout is valid");

            let lines = lines.into_iter().map(|line| &content[line]).collect::<Vec<_>>();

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
            let error = multiline_string_lines(content).expect_err("the layout is wrong");

            assert_eq!((error.kind(), &content[error.range().clone()]), (kind, part), "{content:?}");
        }
    }
}
