use bray_symbols::{AnySymbolId, SemanticSymbol};

use crate::semantic::model::ValueTable;
use crate::{InterfaceSemanticInternError, InterfaceSymbolReference, InterfaceSymbolResolver};

pub(super) fn resolve_symbol(
    symbols: &impl InterfaceSymbolResolver,
    reference: &InterfaceSymbolReference,
) -> Result<AnySymbolId, InterfaceSemanticInternError> {
    // Resolution errors own an Arc-backed reference so they can cross the loading boundary.
    symbols
        .resolve(reference)
        .ok_or_else(|| InterfaceSemanticInternError::UnresolvedSymbol(reference.clone()))
}

pub(super) fn resolve<S: SemanticSymbol>(
    symbols: &impl InterfaceSymbolResolver,
    reference: &InterfaceSymbolReference,
) -> Result<S, InterfaceSemanticInternError> {
    let symbol = resolve_symbol(symbols, reference)?;

    S::try_from_symbol(symbol).ok_or_else(|| invalid_symbol(reference))
}

pub(super) fn invalid_symbol(reference: &InterfaceSymbolReference) -> InterfaceSemanticInternError {
    // The error owns this Arc-backed reference independently of the decoded table.
    InterfaceSemanticInternError::InvalidSymbolKind(reference.clone())
}

pub(super) fn finish_table<I>(table: ValueTable<Option<I>>) -> Result<ValueTable<I>, InterfaceSemanticInternError> {
    table
        .try_map(|id| id)
        .ok_or(InterfaceSemanticInternError::UnresolvedValueGraph)
}
