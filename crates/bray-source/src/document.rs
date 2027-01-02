use std::fmt;
use std::sync::Arc;

use bray_base::NonEmptySharedStr;

use crate::line_index::LineColumn;

/// A position in a source document that is known by its name alone.
///
/// Compiled packages and programs name their sources this way, because they outlive the compilation that read the
/// text.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct DocumentPosition {
    document: NonEmptySharedStr,
    position: LineColumn,
}

impl DocumentPosition {
    /// Creates a position in the named document.
    pub const fn new(document: NonEmptySharedStr, position: LineColumn) -> Self {
        Self { document, position }
    }

    /// Creates a position from stored parts, unless the name is empty or a number is zero.
    pub fn try_new(document: impl Into<Arc<str>>, line: u32, column: u32) -> Option<Self> {
        Some(Self::new(
            NonEmptySharedStr::try_new(document)?,
            LineColumn::try_new(line, column)?,
        ))
    }

    /// Returns the name of the document.
    pub const fn document(&self) -> &NonEmptySharedStr {
        &self.document
    }

    /// Returns the one-based line and column.
    pub const fn position(&self) -> LineColumn {
        self.position
    }
}

impl fmt::Display for DocumentPosition {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "{}:{}:{}",
            self.document.as_str(),
            self.position.line(),
            self.position.column()
        )
    }
}

#[cfg(test)]
mod tests {
    use super::DocumentPosition;

    #[test]
    fn a_position_reads_as_document_line_and_column() {
        let position = DocumentPosition::try_new("src/main.bray", 5, 12).expect("the position must be valid");

        assert_eq!(position.to_string(), "src/main.bray:5:12");
    }

    #[test]
    fn a_position_has_a_name_and_counts_from_one() {
        assert_eq!(DocumentPosition::try_new("", 1, 1), None);
        assert_eq!(DocumentPosition::try_new("main.bray", 0, 1), None);
        assert_eq!(DocumentPosition::try_new("main.bray", 1, 0), None);
    }
}
