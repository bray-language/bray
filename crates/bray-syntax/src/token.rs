use std::collections::HashSet;
use std::fmt::{self, Write};
use std::sync::Arc;

use bray_base::ContentHashBuilder;
use bray_source::{TextRange, TextSize};

use crate::SyntaxKind;
use crate::green::{checked_add, checked_sub};
use crate::text::{text_from_writer, text_width};
use crate::trivia::{SyntaxTrivia, Trivia, TriviaRef, Whitespace};

/// Presence state for a syntax token.
///
/// Present tokens correspond to source text produced by lexing. Missing tokens
/// are parser-inserted recovery markers with an expected token kind and zero
/// source width.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum SyntaxTokenPresence {
    /// Token text is present in source.
    Present,
    /// Token was inserted by syntax recovery.
    Missing,
}

impl SyntaxTokenPresence {
    /// Returns whether this token presence represents source text.
    pub const fn is_present(self) -> bool {
        matches!(self, Self::Present)
    }

    /// Returns whether this token presence represents parser recovery.
    pub const fn is_missing(self) -> bool {
        matches!(self, Self::Missing)
    }
}

/// The texts of the tokens of one source, so tokens with the same text share it.
#[derive(Debug, Default)]
pub struct SharedTexts(HashSet<Arc<str>, ContentHashBuilder>);

impl SharedTexts {
    fn share(&mut self, text: &str) -> Arc<str> {
        if let Some(shared) = self.0.get(text) {
            return Arc::clone(shared);
        }

        let shared = Arc::<str>::from(text);

        self.0.insert(Arc::clone(&shared));

        shared
    }
}

/// A token without its position, as green syntax nodes store it.
///
/// A tree has a token for every few bytes of its source, so the common ones take little memory.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(crate) enum GreenToken {
    /// A token with the fixed text of its kind, or without text for a kind that has none.
    Fixed {
        kind: SyntaxKind,
        leading: Whitespace,
        trailing: Whitespace,
    },
    /// A token with another text.
    Text {
        kind: SyntaxKind,
        leading: Whitespace,
        trailing: Whitespace,
        text: Arc<str>,
    },
    /// A token with comments or unusual whitespace around it.
    Commented {
        kind: SyntaxKind,
        token: Arc<CommentedToken>,
    },
    /// A token that syntax recovery inserted.
    Missing {
        kind: SyntaxKind,
    },
    /// The place of a body whose content is hidden.
    Hidden {
        width: TextSize,
        leading: TextSize,
        trailing: TextSize,
    },
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(crate) struct CommentedToken {
    /// The text, unless the kind has it.
    text: Option<Arc<str>>,
    leading: Trivia,
    trailing: Trivia,
}

impl GreenToken {
    fn new(kind: SyntaxKind, text: &str, texts: &mut SharedTexts) -> Self {
        let (leading, trailing) = (Whitespace::NONE, Whitespace::NONE);

        if text == fixed_text(kind) {
            Self::Fixed { kind, leading, trailing }
        } else {
            Self::Text { kind, leading, trailing, text: texts.share(text) }
        }
    }

    pub(crate) const fn kind(&self) -> SyntaxKind {
        match self {
            Self::Fixed { kind, .. }
            | Self::Text { kind, .. }
            | Self::Commented { kind, .. }
            | Self::Missing { kind } => *kind,
            Self::Hidden { .. } => SyntaxKind::HiddenBodyToken,
        }
    }

    pub(crate) const fn presence(&self) -> SyntaxTokenPresence {
        match self {
            Self::Missing { .. } => SyntaxTokenPresence::Missing,
            _ => SyntaxTokenPresence::Present,
        }
    }

    /// Returns the text without trivia. A hidden body has none.
    pub(crate) fn text(&self) -> &str {
        match self {
            Self::Fixed { kind, .. } => fixed_text(*kind),
            Self::Text { text, .. } => text,
            Self::Commented { kind, token } => token.text.as_deref().unwrap_or_else(|| fixed_text(*kind)),
            Self::Missing { .. } | Self::Hidden { .. } => "",
        }
    }

    /// Returns the width of the source that the token covers without its trivia.
    pub(crate) fn width(&self) -> TextSize {
        match self {
            Self::Hidden { width, .. } => *width,
            _ => text_width(self.text()),
        }
    }

    /// Returns the width of the source that the token covers with its trivia.
    pub(crate) fn full_width(&self) -> TextSize {
        let (leading, width, trailing) = match self {
            Self::Fixed { kind, leading, trailing } => {
                (leading.width(), text_width(fixed_text(*kind)), trailing.width())
            }
            Self::Text { leading, trailing, text, .. } => (leading.width(), text_width(text), trailing.width()),
            Self::Commented { token, .. } => {
                (token.leading.as_ref().width(), self.width(), token.trailing.as_ref().width())
            }
            Self::Missing { .. } => return TextSize::ZERO,
            Self::Hidden { width, leading, trailing } => (*leading, *width, *trailing),
        };

        let with_leading = checked_add(leading, width, "green token width");

        checked_add(with_leading, trailing, "green token width")
    }

    /// Returns the range of the token text, without trivia, for a token whose trivia begins at `start`.
    pub(crate) fn range(&self, start: TextSize) -> TextRange {
        let token_start = checked_add(start, self.leading_trivia_width(), "green token start");

        TextRange::new(token_start, checked_add(token_start, self.width(), "green token end"))
    }

    pub(crate) fn leading_trivia_width(&self) -> TextSize {
        match self {
            Self::Hidden { leading, .. } => *leading,
            _ => self.leading_trivia().width(),
        }
    }

    pub(crate) fn trailing_trivia_width(&self) -> TextSize {
        match self {
            Self::Hidden { trailing, .. } => *trailing,
            _ => self.trailing_trivia().width(),
        }
    }

    pub(crate) fn leading_trivia(&self) -> TriviaRef<'_> {
        match self {
            Self::Fixed { leading, .. } | Self::Text { leading, .. } => TriviaRef::Whitespace(*leading),
            Self::Commented { token, .. } => token.leading.as_ref(),
            Self::Missing { .. } | Self::Hidden { .. } => TriviaRef::NONE,
        }
    }

    pub(crate) fn trailing_trivia(&self) -> TriviaRef<'_> {
        match self {
            Self::Fixed { trailing, .. } | Self::Text { trailing, .. } => TriviaRef::Whitespace(*trailing),
            Self::Commented { token, .. } => token.trailing.as_ref(),
            Self::Missing { .. } | Self::Hidden { .. } => TriviaRef::NONE,
        }
    }

    fn set_leading_trivia(&mut self, trivia: Trivia) {
        match (self, trivia) {
            (Self::Fixed { leading, .. } | Self::Text { leading, .. }, Trivia::Whitespace(whitespace)) => {
                *leading = whitespace;
            }
            (token, trivia) => token.commented().leading = trivia,
        }
    }

    fn set_trailing_trivia(&mut self, trivia: Trivia) {
        match (self, trivia) {
            (Self::Fixed { trailing, .. } | Self::Text { trailing, .. }, Trivia::Whitespace(whitespace)) => {
                *trailing = whitespace;
            }
            (token, trivia) => token.commented().trailing = trivia,
        }
    }

    /// Returns the representation that holds any trivia.
    fn commented(&mut self) -> &mut CommentedToken {
        let (text, leading, trailing) = match self {
            Self::Commented { token, .. } => return Arc::make_mut(token),
            Self::Fixed { leading, trailing, .. } => (None, *leading, *trailing),
            Self::Text { leading, trailing, text, .. } => (Some(Arc::clone(text)), *leading, *trailing),
            Self::Missing { .. } | Self::Hidden { .. } => panic!("only tokens with source text carry trivia"),
        };

        let token = Arc::new(CommentedToken {
            text,
            leading: Trivia::Whitespace(leading),
            trailing: Trivia::Whitespace(trailing),
        });

        *self = Self::Commented { kind: self.kind(), token };

        self.commented()
    }
}

/// Returns the text of a token that stores none.
const fn fixed_text(kind: SyntaxKind) -> &'static str {
    match kind.fixed_text() {
        Some(text) => text,
        None => "",
    }
}

/// Range-bearing syntax token produced by lexical analysis or syntax traversal.
///
/// A token has its text, the trivia around it and its position.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct SyntaxToken {
    token: GreenToken,
    /// Where the leading trivia begins.
    start: TextSize,
}

impl SyntaxToken {
    /// Creates a token without trivia whose text begins at `start`.
    ///
    /// Panics when `kind` is not a token kind.
    pub fn new(kind: SyntaxKind, start: TextSize, text: &str, texts: &mut SharedTexts) -> Self {
        assert!(kind.is_token());

        Self { token: GreenToken::new(kind, text, texts), start }
    }

    /// Creates an end-of-file token at `offset`.
    pub fn end_of_file(offset: TextSize) -> Self {
        Self::new(SyntaxKind::EndOfFileToken, offset, "", &mut SharedTexts::default())
    }

    /// Creates a missing token with the expected `kind` at `offset`.
    ///
    /// Missing tokens have zero source width and no trivia. They can occupy
    /// typed token slots without claiming that source text was present.
    ///
    /// Panics when `kind` is not a token kind.
    pub fn missing(kind: SyntaxKind, offset: TextSize) -> Self {
        assert!(kind.is_token());

        Self { token: GreenToken::Missing { kind }, start: offset }
    }

    /// Reclassifies a token for a contextual syntax role while preserving its text and trivia.
    ///
    /// Panics when `kind` is not a token kind.
    pub fn with_kind(self, kind: SyntaxKind) -> Self {
        if self.is_missing() {
            return Self::missing(kind, self.start);
        }

        let mut token = Self::new(kind, self.start, self.text(), &mut SharedTexts::default());

        // The trivia keep their place, so the token still begins where they do.
        token.token.set_leading_trivia(self.token.leading_trivia().to_owned());
        token.token.set_trailing_trivia(self.token.trailing_trivia().to_owned());

        token
    }

    /// Adds trivia before a token that has none there.
    pub fn with_leading_trivia<'text>(mut self, trivia: impl IntoIterator<Item = (SyntaxKind, &'text str)>) -> Self {
        assert_eq!(self.token.leading_trivia_width(), TextSize::ZERO);

        let trivia = Trivia::new(trivia);

        self.start = checked_sub(self.start, trivia.as_ref().width(), "leading trivia start");
        self.token.set_leading_trivia(trivia);

        self
    }

    /// Adds trivia after a token that has none there.
    pub fn with_trailing_trivia<'text>(mut self, trivia: impl IntoIterator<Item = (SyntaxKind, &'text str)>) -> Self {
        assert_eq!(self.token.trailing_trivia_width(), TextSize::ZERO);

        self.token.set_trailing_trivia(Trivia::new(trivia));

        self
    }

    /// Returns this token without its position.
    pub(crate) fn into_green(self) -> GreenToken {
        self.token
    }

    /// Returns the token kind.
    pub const fn kind(&self) -> SyntaxKind {
        self.token.kind()
    }

    /// Returns whether this token is the end-of-file marker.
    pub const fn is_end_of_file(&self) -> bool {
        matches!(self.token.kind(), SyntaxKind::EndOfFileToken)
    }

    /// Returns this token's presence state.
    pub const fn presence(&self) -> SyntaxTokenPresence {
        self.token.presence()
    }

    /// Returns whether this token corresponds to source text.
    pub const fn is_present(&self) -> bool {
        self.token.presence().is_present()
    }

    /// Returns whether this token was inserted by syntax recovery.
    pub const fn is_missing(&self) -> bool {
        self.token.presence().is_missing()
    }

    /// Returns the token source byte range, excluding trivia.
    pub fn range(&self) -> TextRange {
        self.token.range(self.start)
    }

    /// Returns the token start byte offset, excluding trivia.
    pub fn start(&self) -> TextSize {
        self.range().start()
    }

    /// Returns the token exclusive end byte offset, excluding trivia.
    pub fn end(&self) -> TextSize {
        self.range().end()
    }

    /// Returns the exact token text, excluding trivia. A missing token has none.
    pub fn text(&self) -> &str {
        self.token.text()
    }

    /// Returns the exact token text, excluding trivia. Names share it with the token.
    pub fn shared_text(&self) -> Arc<str> {
        match &self.token {
            GreenToken::Text { text, .. } => Arc::clone(text),
            GreenToken::Commented { token, .. } if let Some(text) = &token.text => Arc::clone(text),
            token => Arc::from(token.text()),
        }
    }

    /// Returns the leading trivia attached to this token.
    pub fn leading_trivia(&self) -> impl ExactSizeIterator<Item = SyntaxTrivia<'_>> + Clone {
        self.token.leading_trivia().at(self.start)
    }

    /// Returns the trailing trivia attached to this token.
    pub fn trailing_trivia(&self) -> impl ExactSizeIterator<Item = SyntaxTrivia<'_>> + Clone {
        self.token.trailing_trivia().at(self.end())
    }

    /// Returns the source byte range covering this token and all attached trivia.
    pub fn full_range(&self) -> TextRange {
        TextRange::new(self.start, checked_add(self.start, self.token.full_width(), "token end"))
    }

    /// Returns this token's leading trivia, token text, and trailing trivia.
    pub fn full_text(&self) -> String {
        text_from_writer(|writer| SyntaxTokenView::new(&self.token, self.start).write_full_text(writer))
    }
}

/// Borrowed view of a syntax token during traversal.
///
/// Reading a view allocates nothing. [`SyntaxTokenView::to_token`] creates the token with its trivia.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SyntaxTokenView<'syntax> {
    token: &'syntax GreenToken,
    start: TextSize,
}

impl<'syntax> SyntaxTokenView<'syntax> {
    pub(crate) const fn new(token: &'syntax GreenToken, start: TextSize) -> Self {
        Self { token, start }
    }

    /// Returns the token kind.
    pub fn kind(self) -> SyntaxKind {
        self.token.kind()
    }

    /// Returns the source range of the token text, without trivia.
    pub fn range(self) -> TextRange {
        self.token.range(self.start)
    }

    /// Returns the exact token text, without trivia. A missing token has none.
    pub fn text(self) -> &'syntax str {
        self.token.text()
    }

    /// Returns whether syntax recovery inserted this token.
    pub fn is_missing(self) -> bool {
        self.token.presence().is_missing()
    }

    /// Creates the token with its leading and trailing trivia.
    pub fn to_token(self) -> SyntaxToken {
        // The token shares its immutable text and trivia with the tree.
        SyntaxToken { token: self.token.clone(), start: self.start }
    }

    pub(crate) fn write_full_text(self, writer: &mut dyn Write) -> fmt::Result {
        writer.write_str(self.token.leading_trivia().text())?;
        writer.write_str(self.token.text())?;

        writer.write_str(self.token.trailing_trivia().text())
    }
}

#[cfg(test)]
mod tests {
    use bray_source::{TextRange, TextSize};

    use super::{SharedTexts, SyntaxToken, SyntaxTokenPresence};
    use crate::green::{GreenElement, GreenNode};
    use crate::test_support::{SPACE, text_token, token};
    use crate::{SyntaxKind, SyntaxTrivia};

    #[test]
    fn contextual_reclassification_preserves_text_and_trivia() {
        let with_trivia = |token: SyntaxToken| token.with_leading_trivia([SPACE]).with_trailing_trivia([SPACE]);
        let original = with_trivia(token(SyntaxKind::StaticKeyword, 1, 7));
        let contextual = original.clone().with_kind(SyntaxKind::IdentifierToken);

        assert_eq!(contextual, with_trivia(text_token(SyntaxKind::IdentifierToken, 1, "static")));
        assert_eq!(original.kind(), SyntaxKind::StaticKeyword);
    }

    #[test]
    fn tokens_carry_kind_range_text_and_trivia() {
        let token = token(SyntaxKind::FuncKeyword, 1, 5)
            .with_leading_trivia([SPACE])
            .with_trailing_trivia([(SyntaxKind::WhitespaceTrivia, "\n")]);

        assert_eq!(token.kind(), SyntaxKind::FuncKeyword);
        assert_eq!(token.presence(), SyntaxTokenPresence::Present);

        assert!(token.is_present());
        assert!(!token.is_missing());

        assert_eq!(token.range(), TextRange::new(TextSize::new(1), TextSize::new(5)));

        assert_eq!(token.start(), TextSize::new(1));
        assert_eq!(token.end(), TextSize::new(5));

        assert_eq!(token.text(), "func");
        assert!(token.leading_trivia().map(SyntaxTrivia::text).eq([" "]));
        assert!(token.trailing_trivia().map(SyntaxTrivia::text).eq(["\n"]));

        assert_eq!(token.full_range(), TextRange::new(TextSize::ZERO, TextSize::new(6)));
    }

    #[test]
    fn tokens_share_equal_texts() {
        let mut texts = SharedTexts::default();

        let mut identifier = |start, text| {
            SyntaxToken::new(SyntaxKind::IdentifierToken, TextSize::new(start), text, &mut texts).shared_text()
        };

        let first = identifier(0, "value");
        let second = identifier(6, "value");
        let other = identifier(12, "other");

        assert!(std::sync::Arc::ptr_eq(&first, &second));
        assert_eq!(other.as_ref(), "other");
    }

    #[test]
    fn eof_tokens_are_empty_at_offset() {
        let token = SyntaxToken::end_of_file(TextSize::new(8));

        assert_eq!(token.kind(), SyntaxKind::EndOfFileToken);

        assert!(token.is_end_of_file());
        assert!(token.is_present());
        assert!(!token.is_missing());

        assert_eq!(token.range(), TextRange::empty(TextSize::new(8)));
        assert_eq!(token.text(), "");
        assert_eq!(token.full_text(), "");
    }

    #[test]
    fn missing_tokens_are_zero_width_recovery_tokens() {
        let token = SyntaxToken::missing(SyntaxKind::SemicolonToken, TextSize::new(4));
        let eof = SyntaxToken::end_of_file(TextSize::new(4));

        assert_eq!(token.kind(), SyntaxKind::SemicolonToken);
        assert_eq!(token.presence(), SyntaxTokenPresence::Missing);

        assert!(token.is_missing());
        assert!(!token.is_present());

        assert_eq!(token.range(), TextRange::empty(TextSize::new(4)));
        assert_eq!(token.leading_trivia().len(), 0);
        assert_eq!(token.trailing_trivia().len(), 0);
        assert_eq!(token.text(), "");
        assert_eq!(token.full_text(), "");

        assert_eq!(eof.kind(), SyntaxKind::EndOfFileToken);
        assert!(!eof.is_missing());
    }

    #[test]
    fn invalid_tokens_use_invalid_kind() {
        let token = text_token(SyntaxKind::InvalidToken, 2, "???");

        assert_eq!(token.kind(), SyntaxKind::InvalidToken);
        assert_eq!(token.text(), "???");
    }

    #[test]
    fn tokens_reconstruct_exact_source_text_with_trivia() {
        let token = text_token(SyntaxKind::IdentifierToken, 8, "main")
            .with_leading_trivia([
                (SyntaxKind::LineCommentTrivia, "// docs"),
                (SyntaxKind::WhitespaceTrivia, "\n"),
            ])
            .with_trailing_trivia([SPACE]);

        assert_eq!(token.full_text(), "// docs\nmain ");
        assert_eq!(token.full_range(), TextRange::new(TextSize::ZERO, TextSize::new(13)));
    }

    #[test]
    fn syntax_tokens_are_send_and_sync() {
        assert_send_sync::<SyntaxToken>();
    }

    #[test]
    #[should_panic]
    fn tokens_reject_non_token_kinds() {
        let _ = text_token(SyntaxKind::SourceUnit, 0, "");
    }

    #[test]
    #[should_panic]
    fn missing_tokens_reject_trivia() {
        let _ = SyntaxToken::missing(SyntaxKind::SemicolonToken, TextSize::new(4)).with_leading_trivia([SPACE]);
    }

    fn assert_send_sync<T: Send + Sync>() {}

    #[test]
    fn token_views_describe_the_token_that_they_create() {
        let range = TextRange::new(TextSize::new(5), TextSize::new(9));

        let token = token(SyntaxKind::FuncKeyword, 5, 9)
            .with_leading_trivia([(SyntaxKind::WhitespaceTrivia, "  ")])
            .with_trailing_trivia([SPACE]);

        let node = GreenNode::new(SyntaxKind::SourceUnit, [GreenElement::from(token.clone())]);
        let view = node.child_tokens(TextSize::new(3)).next().expect("the node has one token");

        assert_eq!(
            (view.kind(), view.range(), view.is_missing()),
            (SyntaxKind::FuncKeyword, range, false)
        );

        assert_eq!(view.to_token(), token);
    }
}
