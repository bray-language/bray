use std::sync::{Arc, OnceLock};

use crate::{InterfaceSemanticRecord, InterfaceValidationError};

/// The directory of an interface's semantic records, decoded by the first query that needs it.
#[derive(Debug, Default)]
pub(crate) struct SemanticRecordIndex {
    pub(super) directory: OnceLock<Result<Arc<[InterfaceSemanticRecord]>, InterfaceValidationError>>,
}
