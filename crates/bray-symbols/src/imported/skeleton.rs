mod build;
mod error;
mod input;
mod memos;
mod records;
mod snapshot;
mod surfaces;

pub use error::ImportedSymbolSkeletonBuildError;
pub use input::{ImportedOverloadArm, ImportedReExport, ImportedSymbolSkeletonInput};
pub use snapshot::ImportedSymbolSkeleton;

#[cfg(any(test, feature = "test-support"))]
pub(crate) mod test_support;
