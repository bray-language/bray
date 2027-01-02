use bray_syntax::{SyntaxKind, SyntaxToken, SyntaxTrivia};

use super::context::{is_line_comment, separates_member_paragraph};
use super::engine::Formatter;
use super::line_ending;
use super::syntax::is_documentation_comment;
use crate::FormatterRule;

impl Formatter<'_> {
    /// Writes the comments that end the source.
    pub(super) fn write_final_trivia(&mut self, token: &SyntaxToken) {
        // A comment on the last line belongs to the end of the file, and not to the token before it.
        let continues_line = self.source_line_breaks_pending == 0
            && token
                .leading_trivia()
                .take_while(|trivia| !line_ending::contains(trivia.text()))
                .any(|trivia| trivia.kind() != SyntaxKind::WhitespaceTrivia);

        if continues_line {
            self.writer.clear_newlines();
        }

        self.write_trivia(token.leading_trivia());
        self.write_trivia(token.trailing_trivia());
    }

    pub(super) fn write_trivia<'token>(&mut self, trivia: impl Iterator<Item = SyntaxTrivia<'token>>) {
        let mut line_breaks = 0_u8;
        let mut last_comment = None;

        for item in trivia {
            let text = item.text();

            if item.kind() == SyntaxKind::WhitespaceTrivia {
                let item_line_breaks = line_ending::count(text);

                line_breaks = line_breaks.saturating_add(item_line_breaks);

                if item_line_breaks == 0 && !text.is_empty() {
                    self.source_space_pending = true;
                } else if item_line_breaks > 0 {
                    self.source_line_breaks_pending = self.source_line_breaks_pending.saturating_add(item_line_breaks);

                    self.source_space_pending = false;
                }

                continue;
            }

            // A comment that starts a member paragraph keeps the blank line before it. The trailing trivia of the previous
            // member holds that line break.
            let member_paragraph = self.configuration.is_enabled(FormatterRule::MemberParagraphSpacing)
                && separates_member_paragraph(
                    item.kind(),
                    self.previous.kind,
                    &self.nodes,
                    self.source_line_breaks_pending,
                );

            // The same is true below the block that ends a body.
            let below_block =
                self.previous.kind == Some(SyntaxKind::CloseBraceToken) && self.source_line_breaks_pending > 0;

            self.apply_trivia_line_breaks(if member_paragraph {
                2
            } else {
                line_breaks.max(u8::from(below_block))
            });

            line_breaks = 0;
            last_comment = Some(item.kind());

            if !self.writer.is_line_start() && self.configuration.is_enabled(FormatterRule::CommentPlacement) {
                self.writer.request_space();
            }

            self.writer.write_comment(text);

            if is_line_comment(item.kind()) || line_ending::contains(text) {
                self.writer.request_newlines(1);
            }
        }

        if let Some(last_comment) = last_comment {
            // A Braydoc comment stays next to the declaration it documents.
            let documents_next = is_documentation_comment(last_comment)
                && self.configuration.is_enabled(FormatterRule::CommentPlacement);

            self.apply_trivia_line_breaks(if documents_next {
                line_breaks.min(1)
            } else {
                line_breaks
            });
        }
    }

    fn apply_trivia_line_breaks(&mut self, line_breaks: u8) {
        match line_breaks {
            0 => {}
            1 => self.writer.request_newlines(1),
            _ => self.writer.request_newlines(2),
        }

        self.source_space_pending = false;
        self.source_line_breaks_pending = 0;
    }
}
