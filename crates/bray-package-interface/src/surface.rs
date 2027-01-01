mod decoding;
mod encoding;
mod model;
mod presentation;
mod reference;

mod validation;

pub use model::{
    CompilerKnownReferenceError, CompilerKnownSymbolReference, DependencyInterfaceId, InterfaceDependency,
    InterfaceProductIdentity, InterfaceProductKind, InterfacePublicSurface, InterfaceReExport,
    InterfaceSymbolReference, PackageInterfaceIdentity, PackageInterfaceSurface, PackageInterfaceSurfaceBuildError,
};

pub(crate) use decoding::{
    decode_dependencies, decode_metadata, decode_overload_arms, decode_re_exports, decode_strings, decode_surface,
    decode_symbols, read_string,
};
pub(crate) use encoding::{EncodedSurfaceSection, encode_surface};
pub use presentation::diagnostic_surface_problem;
