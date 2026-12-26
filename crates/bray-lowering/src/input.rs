mod model;
mod requirements;
mod storage;

pub use model::LoweringInput;
pub(crate) use model::ScopeOwners;
pub use requirements::{
    AssertedPostcondition, BodyChecks, BoundsReports, ClauseCheck, EntryCheck, ErasedRequirementReports,
    InvokedDeclaration, InvokedDeclarations, OperatorChecks, RestatedMembers, TraitMemberCall,
};

#[cfg(test)]
pub(crate) use requirements::EMPTY_INVOKED_DECLARATIONS;
