#[cfg(test)]
mod declaration;
mod names;
mod per_source;
mod publication;
mod recursion;
mod source;
mod trusted;

// rust-style: allow(separate-test-module, reason = "the tests compile whole programs to check source, unit and unused diagnostics together")
#[cfg(test)]
mod tests;
mod unit;
mod unneeded;
mod unused;

pub(crate) use per_source::SourceCheckPart;
pub(super) use per_source::{CheckStage, SourceCheck};
pub(super) use source::{
    diagnostic_interface_symbol_reference, diagnostic_product_kind, labeled_source_diagnostic, source_diagnostic,
    symbol_diagnostic_identity,
};
