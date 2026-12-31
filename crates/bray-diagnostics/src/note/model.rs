use super::DiagnosticNoteKind;
use crate::argument::DiagnosticArg;

/// Structured note attached to a diagnostic.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct DiagnosticNote {
    kind: DiagnosticNoteKind,
    args: Vec<DiagnosticArg>,
}

impl DiagnosticNote {
    /// Creates a note with no message arguments.
    pub fn new(kind: DiagnosticNoteKind) -> Self {
        Self { kind, args: Vec::new() }
    }

    /// Adds one typed argument to the note.
    pub fn with_arg(mut self, arg: DiagnosticArg) -> Self {
        self.args.push(arg);

        self
    }

    /// Returns the stable note category.
    pub const fn kind(&self) -> DiagnosticNoteKind {
        self.kind
    }

    /// Returns the typed note arguments.
    pub fn args(&self) -> &[DiagnosticArg] {
        &self.args
    }
}

#[cfg(test)]
mod tests {
    use super::DiagnosticNote;
    use crate::{DiagnosticArg, DiagnosticArgName, DiagnosticArgValue, DiagnosticNoteKind};

    #[test]
    fn notes_carry_kind_and_typed_args() {
        let note = DiagnosticNote::new(DiagnosticNoteKind::SourceMustBeUtf8).with_arg(DiagnosticArg::new(
            DiagnosticArgName::ByteCount,
            DiagnosticArgValue::ByteCount(2),
        ));

        assert_eq!(note.kind(), DiagnosticNoteKind::SourceMustBeUtf8);
        assert_eq!(note.kind().as_str(), "source_must_be_utf8");

        assert_eq!(
            note.args(),
            &[DiagnosticArg::new(
                DiagnosticArgName::ByteCount,
                DiagnosticArgValue::ByteCount(2)
            )]
        );
    }
}
