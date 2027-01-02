use bray_ir::MirSourceAnchor;
use bray_source::DocumentPosition;

/// The source position that debug information gives for one MIR source anchor.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct CodegenDebugLocation {
    anchor: MirSourceAnchor,
    position: DocumentPosition,
}

impl CodegenDebugLocation {
    /// Creates the source position of a MIR anchor.
    pub const fn new(anchor: MirSourceAnchor, position: DocumentPosition) -> Self {
        Self { anchor, position }
    }

    /// Returns the MIR source anchor represented by this location.
    pub const fn anchor(&self) -> &MirSourceAnchor {
        &self.anchor
    }

    /// Returns the position in the normalized source file.
    pub const fn position(&self) -> &DocumentPosition {
        &self.position
    }
}
