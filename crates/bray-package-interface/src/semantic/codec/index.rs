use std::sync::{Arc, OnceLock};

use crate::decode::DecodeBudget;
use crate::{InterfaceSemanticRecord, InterfaceValidationError};

/// The directory of an interface's semantic records, decoded by the first query that needs it.
#[derive(Debug, Default)]
pub(crate) struct SemanticRecordIndex {
    pub(super) directory: OnceLock<Result<SemanticDirectory, InterfaceValidationError>>,
}

#[derive(Debug)]
pub(super) struct SemanticDirectory {
    pub(super) records: Arc<[InterfaceSemanticRecord]>,
    pub(super) budget: DecodeBudget,
}
