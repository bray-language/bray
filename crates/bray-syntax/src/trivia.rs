use std::str;

use bray_source::{TextRange, TextSize};

use crate::SyntaxKind;
use crate::green::checked_add;
use crate::text::text_width;

/// Whitespace or a comment before or after the text of a token.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct SyntaxTrivia<'token> {
    kind: SyntaxKind,
    start: TextSize,
    text: &'token str,
}

impl<'token> SyntaxTrivia<'token> {
    /// Returns the trivia kind.
    pub const fn kind(self) -> SyntaxKind {
        self.kind
    }

    /// Returns the exact text of the trivia.
    pub const fn text(self) -> &'token str {
        self.text
    }

    /// Returns the trivia source byte range.
    pub fn range(self) -> TextRange {
        TextRange::new(self.start, checked_add(self.start, text_width(self.text), "trivia end"))
    }
}

/// The trivia on one side of a token.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(crate) enum Trivia {
    Whitespace(Whitespace),
    List(TriviaList),
}

impl Trivia {
    /// Creates the trivia of one side from kinds and texts in source order.
    pub(crate) fn new<'text>(trivia: impl IntoIterator<Item = (SyntaxKind, &'text str)>) -> Self {
        let mut trivia = trivia.into_iter();

        let Some(first) = trivia.next() else {
            return Self::Whitespace(Whitespace::NONE);
        };

        let second = trivia.next();

        if let (SyntaxKind::WhitespaceTrivia, text) = first
            && second.is_none()
            && let Some(whitespace) = Whitespace::from_text(text)
        {
            return Self::Whitespace(whitespace);
        }

        Self::List(TriviaList::new([first].into_iter().chain(second).chain(trivia)))
    }

    pub(crate) fn as_ref(&self) -> TriviaRef<'_> {
        match self {
            Self::Whitespace(whitespace) => TriviaRef::Whitespace(*whitespace),
            Self::List(list) => TriviaRef::List(list),
        }
    }
}

/// Borrowed trivia on one side of a token.
#[derive(Clone, Copy)]
pub(crate) enum TriviaRef<'token> {
    Whitespace(Whitespace),
    List(&'token TriviaList),
}

impl<'token> TriviaRef<'token> {
    pub(crate) const NONE: Self = Self::Whitespace(Whitespace::NONE);

    pub(crate) fn to_owned(self) -> Trivia {
        match self {
            Self::Whitespace(whitespace) => Trivia::Whitespace(whitespace),
            // Only reclassified tokens copy their comments, which is rare.
            Self::List(list) => Trivia::List(list.clone()),
        }
    }

    /// Returns the text of all trivia together.
    pub(crate) fn text(self) -> &'token str {
        match self {
            Self::Whitespace(whitespace) => whitespace.text(),
            Self::List(list) => &list.text,
        }
    }

    /// Returns the width of all trivia together.
    pub(crate) fn width(self) -> TextSize {
        match self {
            Self::Whitespace(whitespace) => whitespace.width(),
            Self::List(list) => text_width(&list.text),
        }
    }

    /// Returns the trivia one by one when the first one begins at `start`.
    pub(crate) fn at(self, start: TextSize) -> impl ExactSizeIterator<Item = SyntaxTrivia<'token>> + Clone {
        let count = match self {
            Self::Whitespace(whitespace) => usize::from(whitespace != Whitespace::NONE),
            Self::List(list) => list.items.len(),
        };

        let mut offset = 0;

        (0..count).map(move |index| {
            let (kind, end) = match self {
                Self::Whitespace(whitespace) => (SyntaxKind::WhitespaceTrivia, whitespace.text().len()),
                Self::List(list) => list.items[index],
            };

            let text = &self.text()[offset..end];
            let start = checked_add(start, text_width(&self.text()[..offset]), "trivia start");

            offset = end;

            SyntaxTrivia { kind, start, text }
        })
    }
}

/// Trivia that have a comment among them, or whitespace that [`Whitespace`] can't describe.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(crate) struct TriviaList {
    text: Box<str>,
    /// The kind of each trivia and where its part of the text ends.
    items: Box<[(SyntaxKind, usize)]>,
}

impl TriviaList {
    fn new<'text>(trivia: impl Iterator<Item = (SyntaxKind, &'text str)>) -> Self {
        let mut text = String::new();

        let items = trivia
            .map(|(kind, item)| {
                assert!(kind.is_trivia(), "a token has only trivia around its text");

                text.push_str(item);

                (kind, text.len())
            })
            .collect();

        Self { text: text.into(), items }
    }
}

/// Line breaks of one kind followed by spaces, or nothing. Almost all whitespace between tokens has this form.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) struct Whitespace {
    /// Twice the number of line breaks, plus one when each of them is a carriage return with a line feed.
    line_breaks: u8,
    spaces: u8,
}

const LINE_FEEDS: &str = line_breaks_and_spaces(&spacing::<{ MAX_LINE_BREAKS + MAX_SPACES }>(b"\n"));
const CARRIAGE_RETURNS: &str = line_breaks_and_spaces(&spacing::<{ 2 * MAX_LINE_BREAKS + MAX_SPACES }>(b"\r\n"));

// A token stores both numbers in one byte each. Longer whitespace is stored as text.

const MAX_LINE_BREAKS: usize = (u8::MAX / 2) as usize;
const MAX_SPACES: usize = u8::MAX as usize;

/// Returns the largest number of line breaks followed by the largest number of spaces.
const fn spacing<const LENGTH: usize>(line_break: &[u8]) -> [u8; LENGTH] {
    let mut text = [b' '; LENGTH];
    let mut index = 0;

    while index < MAX_LINE_BREAKS * line_break.len() {
        text[index] = line_break[index % line_break.len()];
        index += 1;
    }

    text
}

const fn line_breaks_and_spaces(text: &'static [u8]) -> &'static str {
    match str::from_utf8(text) {
        Ok(text) => text,
        Err(_) => panic!("line breaks and spaces are ASCII"),
    }
}

impl Whitespace {
    pub(crate) const NONE: Self = Self { line_breaks: 0, spaces: 0 };

    /// Describes `text`, unless it has tabs, spaces before a line break, both kinds of line breaks or too much of them.
    fn from_text(text: &str) -> Option<Self> {
        let spaces = text.bytes().rev().take_while(|byte| *byte == b' ').count();
        let line_breaks = &text.as_bytes()[..text.len() - spaces];
        let is_carriage_return = line_breaks.starts_with(b"\r");

        let (count, is_plain) = if is_carriage_return {
            (
                line_breaks.len() / 2,
                line_breaks.chunks(2).all(|line_break| line_break == b"\r\n"),
            )
        } else {
            (line_breaks.len(), line_breaks.iter().all(|byte| *byte == b'\n'))
        };

        if text.is_empty() || !is_plain {
            return None;
        }

        Some(Self {
            line_breaks: u8::try_from(2 * count + usize::from(is_carriage_return)).ok()?,
            spaces: u8::try_from(spaces).ok()?,
        })
    }

    /// Returns the longest line breaks and spaces of this kind, and how many bytes the line breaks of this value take.
    const fn line_break_text(self) -> (&'static str, usize) {
        let count = (self.line_breaks / 2) as usize;

        if self.line_breaks.is_multiple_of(2) {
            (LINE_FEEDS, count)
        } else {
            (CARRIAGE_RETURNS, 2 * count)
        }
    }

    fn text(self) -> &'static str {
        let (longest, line_breaks) = self.line_break_text();

        let first_space = longest.len() - MAX_SPACES;

        &longest[first_space - line_breaks..first_space + usize::from(self.spaces)]
    }

    pub(crate) fn width(self) -> TextSize {
        let (_, line_breaks) = self.line_break_text();

        TextSize::try_from(line_breaks + usize::from(self.spaces)).expect("short whitespace fits in a source")
    }
}

#[cfg(test)]
mod tests {
    use bray_source::{TextRange, TextSize};

    use super::{SyntaxTrivia, Trivia, TriviaRef, Whitespace};
    use crate::SyntaxKind;

    #[test]
    fn whitespace_keeps_its_exact_text() {
        let spaces = [0, 1, 4, 255, 256].map(|count| " ".repeat(count));

        let line_breaks = ["\n", "\r\n"]
            .into_iter()
            .flat_map(|line_break| [0, 1, 2, 127, 128].map(|count| line_break.repeat(count)));

        let mut texts = line_breaks
            .flat_map(|line_breaks| spaces.iter().map(move |spaces| format!("{line_breaks}{spaces}")))
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>();

        texts.extend(["\t", " \n", "\r\n\n", "\n\r\n", "\n \t", "  \n  "].map(str::to_owned));

        for text in texts {
            let trivia = Trivia::new([(SyntaxKind::WhitespaceTrivia, &*text)]);
            let trivia = trivia.as_ref();

            assert_eq!(trivia.text(), text);
            assert_eq!(trivia.width().bytes() as usize, text.len());
            assert_eq!(trivia.at(TextSize::ZERO).map(SyntaxTrivia::text).collect::<Vec<_>>(), [&*text]);

            let line_breaks = text.trim_end_matches(' ');

            let is_plain = text.len() - line_breaks.len() < 256
                && ["\n", "\r\n"]
                    .iter()
                    .any(|line_break| (0..128).any(|count| line_break.repeat(count) == line_breaks));

            assert_eq!(matches!(trivia, TriviaRef::Whitespace(_)), is_plain, "{text:?}");
        }
    }

    #[test]
    fn trivia_return_their_parts_at_any_position() {
        let parts = [
            (SyntaxKind::WhitespaceTrivia, "  "),
            (SyntaxKind::LineCommentTrivia, "// é"),
            (SyntaxKind::WhitespaceTrivia, "\n"),
        ];

        for count in 0..=parts.len() {
            let trivia = Trivia::new(parts[..count].iter().copied());
            let trivia = trivia.as_ref();
            let items = trivia.at(TextSize::new(3));

            assert_eq!(items.len(), count);

            assert!(
                items
                    .clone()
                    .map(|item| (item.kind(), item.text()))
                    .eq(parts[..count].iter().copied())
            );

            let ranges = [(3, 5), (5, 10), (10, 11)]
                .map(|(start, end)| TextRange::new(TextSize::new(start), TextSize::new(end)));

            assert!(items.map(SyntaxTrivia::range).eq(ranges[..count].iter().copied()));
            assert_eq!(trivia.text(), parts[..count].iter().map(|(_, text)| *text).collect::<String>());
        }
    }

    #[test]
    fn no_trivia_have_no_text() {
        assert_eq!(TriviaRef::NONE.text(), "");
        assert_eq!(Whitespace::NONE.width(), TextSize::ZERO);
    }

    #[test]
    #[should_panic(expected = "only trivia")]
    fn trivia_reject_other_kinds() {
        let _ = Trivia::new([(SyntaxKind::IdentifierToken, "a")]);
    }
}
