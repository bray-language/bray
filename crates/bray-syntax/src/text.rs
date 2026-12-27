use std::fmt::{self, Write};

use bray_source::TextSize;

use crate::node::GreenSyntaxNode;

/// Text-writing contract for syntax values.
pub trait SyntaxText {
    /// Appends the exact source text represented by this syntax value.
    fn write_full_text(&self, writer: &mut dyn Write) -> fmt::Result;

    /// Returns the exact source text represented by this syntax value.
    fn full_text(&self) -> String {
        text_from_writer(|writer| self.write_full_text(writer))
    }
}

impl<T> SyntaxText for T
where
    T: GreenSyntaxNode,
{
    fn write_full_text(&self, writer: &mut dyn Write) -> fmt::Result {
        self.green_node().write_text(writer)
    }
}

pub(crate) fn text_from_writer(write_text: impl FnOnce(&mut dyn Write) -> fmt::Result) -> String {
    let mut text = String::new();

    match write_text(&mut text) {
        Ok(()) => {}
        Err(error) => panic!("writing syntax text should not fail for a String: {error:?}"),
    }

    text
}

/// Returns the width of a text that belongs to a source.
pub(crate) fn text_width(text: &str) -> TextSize {
    TextSize::try_from(text.len()).expect("the text of a syntax element fits in a source")
}
