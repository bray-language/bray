//! Lowering from checked semantic trees into Bray MIR.
//!
//! MIR construction authority stays with `bray-mir-construction`, so this crate does not reexport
//! it and a crate without that dependency cannot name it here.
//!
//! ```compile_fail
//! // Fails to compile while the capability stays unreachable through this crate.
//! use bray_lowering::MirConstructionCapability;
//! ```

#![forbid(unsafe_code)]

mod cleanup_outcome;
mod continuation;
mod host;
mod identity;
mod input;
mod lifecycle_call;
mod lowering;
mod numeric;
mod operand;
mod overflow;
mod predicate;
mod realization;
mod result;
mod synthetic;

pub use host::{ExecutableHostLoweringInput, ExecutableHostStatic, lower_executable_host};
pub use identity::executable_unit_kind;
pub use input::{
    AssertedPostcondition, BodyChecks, BoundsReports, ClauseCheck, EntryCheck, ErasedRequirementReports,
    FailureReports, InvokedDeclaration, InvokedDeclarations, LoweringInput, OperatorChecks, QuietEnds, RestatedMembers,
    TraitMemberCall,
};
pub use lowering::{
    EndCall, EndCalls, EndedPart, LoweringError, TypeEndCalls, add_reached_storage, elaborate_cleanup, enter_directly,
    expose_end_calls, lay_out_receiver_record, lower_empty_body, lower_execution_requirements, lower_unit,
    prune_cleanup, record_assumed_targets, record_call_behaviors, record_decided_checks, record_moved_copies,
    record_raw_accesses, share_exits,
};
pub use predicate::{PredicateLoweringContext, PredicateViewEntry, lower_predicate};
pub use realization::{
    ConcreteMirContext, InlineSitePolicy, InliningContext, complete_awaited_calls, directly_completing_body,
    inline_concrete_mir, join_moved_slots, remove_empty_operations, simplify_concrete_mir, synchronous_body,
    with_frame_execution_requirements, with_waiting_owners,
};
pub use result::{CompileTimeUnit, LoweredUnit};
pub use synthetic::{
    ComparedForm, DescribedCase, DestructionBody, HeapStorageLoweringInput, HeapStorageMethod,
    SyntheticLoweringContext, SyntheticLoweringError, TypeFormPart, expand_boundary_owners,
    expand_lifecycle_continuations, expand_sequence_calls, lower_description, lower_heap_storage,
    lower_iteration_callable, lower_lifecycle, lower_numeric_callable, lower_type_form_comparison, repeat_for_parts,
    synchronous_resolution_waits,
};
