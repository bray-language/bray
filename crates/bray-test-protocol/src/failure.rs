use std::sync::Arc;

use bray_base::shared_str;
use bray_source::DocumentPosition;

/// Structured data produced when a built-in assertion fails.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct AssertionFailure {
    source: DocumentPosition,
    message: Option<Arc<str>>,
}

impl AssertionFailure {
    /// Creates an assertion failure without a user-supplied message.
    pub const fn without_message(source: DocumentPosition) -> Self {
        Self { source, message: None }
    }

    /// Creates an assertion failure with its evaluated user message.
    pub fn with_message(source: DocumentPosition, message: impl Into<Arc<str>>) -> Self {
        Self { source, message: Some(shared_str(message)) }
    }

    /// Returns the assertion expression that failed.
    pub const fn source(&self) -> &DocumentPosition {
        &self.source
    }

    /// Returns the evaluated user message when one was supplied.
    pub fn message(&self) -> Option<&str> {
        self.message.as_deref()
    }
}

/// Structured data produced by `std.testing.fail`.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct ExplicitTestFailure {
    source: Option<DocumentPosition>,
    message: Arc<str>,
}

impl ExplicitTestFailure {
    /// Creates an explicit failure from its call source and consumed message.
    pub fn new(source: Option<DocumentPosition>, message: impl Into<Arc<str>>) -> Self {
        Self { source, message: shared_str(message) }
    }

    /// Returns the `std.testing.fail` call that produced the failure.
    pub const fn source(&self) -> Option<&DocumentPosition> {
        self.source.as_ref()
    }

    /// Returns the evaluated failure message.
    pub fn message(&self) -> &str {
        &self.message
    }
}

#[cfg(test)]
mod tests {
    use super::{AssertionFailure, ExplicitTestFailure};
    use bray_source::DocumentPosition;

    #[test]
    fn failures_retain_structured_source_and_messages() {
        let source = DocumentPosition::try_new("tests/3.bray", 7, 12).expect("the position must be valid");

        let assertion = AssertionFailure::with_message(source.clone(), "expected equality");
        let message_free_assertion = AssertionFailure::without_message(source.clone());
        let explicit = ExplicitTestFailure::new(Some(source.clone()), "fixture setup failed");

        assert_eq!(assertion.source(), &source);
        assert_eq!(assertion.message(), Some("expected equality"));
        assert_eq!(message_free_assertion.message(), None);
        assert_eq!(explicit.source(), Some(&source));
        assert_eq!(explicit.message(), "fixture setup failed");

        let source_free = ExplicitTestFailure::new(None, "source unavailable");

        assert_eq!(source_free.source(), None);
        assert_eq!(source_free.message(), "source unavailable");
    }
}
