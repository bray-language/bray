//! Target runtime artifact catalogs and exact product selections.

mod catalog;
mod selection;

pub use catalog::{
    RuntimeArtifactComponentMetadata, RuntimeArtifactDigest, RuntimeArtifactMetadata,
    RuntimeArtifactMetadataBuildError, RuntimeArtifactMetadataDecodeError, RuntimeArtifactPurpose,
    RuntimeNativeIndexMetadata,
};
pub use selection::{
    RuntimeArtifact, RuntimeArtifactBuildError, RuntimeArtifactPlan, RuntimeArtifactSelection,
    RuntimeArtifactSelectionError, RuntimeNativeUnit, RuntimePayloadError,
};
