//! Standard library identities, source authority, and artifact contracts.

#![forbid(unsafe_code)]

mod identity;
mod manifest;
mod resolver;
mod root;
mod signature;
mod source;

pub use identity::{
    COMPILER_SUPPORT_PACKAGE_IDENTITY, CORE_PACKAGE_IDENTITY, PUBLIC_STANDARD_LIBRARY_PACKAGE_IDENTITY,
    PUBLIC_STANDARD_LIBRARY_PRODUCT_IDENTITY, PUBLIC_STANDARD_LIBRARY_SURFACE_IDENTITY, TOOLCHAIN_LIBRARY_PACKAGES,
    is_reserved_standard_library_package, is_toolchain_library_package,
};
pub use manifest::{
    STANDARD_LIBRARY_MANIFEST_FILE_NAME, StandardLibraryArtifact, StandardLibraryArtifactDigest,
    StandardLibraryArtifactKind, StandardLibraryBundleDigest, StandardLibraryBundleManifest,
    StandardLibraryManifestError, StandardLibraryPackageArtifacts, StandardLibraryTargetArtifacts,
    decode_standard_library_manifest, encode_standard_library_manifest, standard_library_target_artifact_directory,
};
pub use resolver::{ResolvedStandardLibraryArtifact, StandardLibraryLoadError, StandardLibraryResolver};
pub use root::StandardLibraryRoot;
pub use signature::{ToolchainKey, ToolchainSignatureError, ToolchainSigningKey};
pub use source::PackageSourceAuthority;
