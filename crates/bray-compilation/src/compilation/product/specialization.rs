pub(in crate::compilation::product) mod identity;
mod instance;
mod kept;
mod reachability;
mod selection;
mod substitution;
mod witness;

pub(super) use instance::ConcreteCodegenInstance;
pub(in crate::compilation) use kept::KeptSelections;
pub(super) use reachability::ConcreteCodegenReachability;
pub(super) use selection::ConcreteCodegenCallee;
