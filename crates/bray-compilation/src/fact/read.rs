use bray_declarations::{PieceReader, TablePiece};
use bray_source::{SourceId, SourceRegions};

use super::task::record_read;

/// A part of the package that an evaluation reads without asking for a fact.
///
/// Facts that read the same table or source depend only on the parts that they have read, so an edit elsewhere leaves
/// them valid.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) enum Read {
    /// A piece of the declarations and symbols of the product.
    Product(TablePiece),
    /// A piece of the declarations and symbols of all module parts, enabled or not.
    Discovery(TablePiece),
    /// A body, or the surface from the first region to the last one.
    Syntax {
        source: SourceId,
        first: u32,
        last: u32,
    },
}

impl Read {
    pub(crate) const fn syntax(source: SourceId, first: u32, last: u32) -> Self {
        // A node that starts in a body lies in it.
        let last = if SourceRegions::is_body(first) {
            first
        } else {
            last
        };

        Self::Syntax { source, first, last }
    }
}

pub(crate) const PRODUCT_READER: PieceReader = PieceReader::new(|piece| record_read(Read::Product(piece)));

pub(crate) const DISCOVERY_READER: PieceReader = PieceReader::new(|piece| record_read(Read::Discovery(piece)));
