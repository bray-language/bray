mod abi;
mod aggregate;
mod arguments;
mod callable_constants;
mod cancellation;
mod cleanup_report;
mod constants;
mod contextual_self;
mod debug;
mod defaults;
mod execution;
mod heap;
mod known;
mod layout;
mod lifecycle;
mod names;
mod native_statics;

// rust-style: allow(separate-test-module, reason = "the tests cover numeric runtime source bodies and their signatures together")
#[cfg(test)]
mod numeric_tests;
mod operations;
mod outgoing;
mod predicate;
mod runtime_signatures;
mod runtime_source;
mod signatures;
mod standard;
mod statics;
mod storage;
mod support;
mod symbols;
mod synthetic;
mod templates;
mod types;
mod value_mappings;

pub(in crate::compilation::product) use cancellation::cancellation_free_instances;
#[cfg(test)]
pub(in crate::compilation) use names::generated_frame_symbol_name;
pub(in crate::compilation) use names::{generated_identity, generated_symbol_name};
pub(in crate::compilation::product) use storage::ProductStaticHostEntry;
pub(super) use support::closed_array_length;
#[cfg(test)]
pub(in crate::compilation) use support::composed_lifecycle;
#[cfg(test)]
pub(in crate::compilation::product) use symbols::NativeBoundaryMapping;

pub(in crate::compilation::product) use support::codegen_checker_error;
