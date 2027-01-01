use crate::DiagnosticSnippet;

/// What a program does with a place that holds a value.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum DiagnosticStorageAccessPurpose {
    Read,
    Change,
    Move,
    Copy,
    SharedBorrow,
    MutableBorrow,
}

impl DiagnosticStorageAccessPurpose {
    /// Returns the stable machine key for this access purpose.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Change => "change",
            Self::Move => "move",
            Self::Copy => "copy",
            Self::SharedBorrow => "shared_borrow",
            Self::MutableBorrow => "mutable_borrow",
        }
    }
}

/// An access that the program may not make.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct DiagnosticStorageAccess {
    /// How the program uses the place.
    pub purpose: DiagnosticStorageAccessPurpose,
    /// The place as the source spells it.
    pub place: DiagnosticSnippet,
}
