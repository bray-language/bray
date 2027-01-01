mod builder;
mod direct_completion;
mod elaboration;
mod error;
mod frame_storages;
mod kind;
pub(crate) mod local_id_remap;
mod model;
mod parts;
pub(crate) mod reconstruction;
mod replacement;
mod reverse_loop;
mod scope;
mod shields;
mod slots;
mod splice;
mod substitution;
mod validation;

pub use builder::MirUnitBuilder;
pub use direct_completion::{
    awaited_calls, complete_awaited_calls, directly_completing_body, suspends_only_in_awaited_calls,
};
pub use elaboration::{
    MakeEndCalls, MirCleanupPlan, MirCleanupReport, MirCleanupScalars, MirDropFlag, MirDropFlagStep, MirElementEnds,
    MirEndAction, MirExitCleanup, MirMatchedEnds, MirValueEnd, ReachOwnedTarget, elaborate_cleanup, enter_directly,
    possible_routes, predicate_borrows, prune_cleanup, share_exits,
};
pub use error::MirCapacityError;
pub use frame_storages::MirFrameStorages;
pub use kind::MirUnitKind;
pub use model::{
    MirExecutableTemplateId, MirGeneratedLifecycleKey, MirGeneratedLifecycleRole, MirImportedExecutableKey, MirUnit,
    MirUnitKey,
};
pub(crate) use parts::PartSemantics;
pub use parts::{MirPart, MirParts, MirPartsCase, MirPartsError, parts_builder_type, repeat_for_parts};
pub use reconstruction::{MirReconstructionMappings, reachable_blocks, reconstruct_reachable, reconstruct_with_edits};
pub use reverse_loop::MirReverseLoop;
pub use scope::{MirCleanupExit, MirRequiredProof, MirScopeEnd};
pub use shields::unobservable_shields;
pub use slots::{join_moved_slots, propagated_slots};
pub use splice::{AwaitedMerge, MirInlineParameters, append_cleanup_continuation, inline_call, merge_awaited_calls};
pub use validation::{MirValidationError, MirValidationSite, MirValidationSubject};
