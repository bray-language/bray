mod model;
mod requirements;

pub use model::LoweringInput;
pub(crate) use model::ScopeOwners;
pub use requirements::{
    AssertedPostcondition, BodyChecks, BoundsReports, ClauseCheck, EntryCheck, ErasedRequirementReports,
    FailureReports, InvokedDeclaration, InvokedDeclarations, OperatorChecks, QuietEnds, RestatedMembers,
    TraitMemberCall,
};

#[cfg(test)]
pub(crate) use requirements::EMPTY_INVOKED_DECLARATIONS;
