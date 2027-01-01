use bray_diagnostics::{DiagnosticInterfaceIdentitySurfaceProblem, DiagnosticInterfaceSymbolGraphProblem};
use bray_symbols::{ImportedIdentitySurfaceError, diagnostic_symbol_kind};

use super::PackageInterfaceSurfaceBuildError;

/// Projects a surface-build failure into its exact locale-neutral diagnostic payload.
pub fn diagnostic_surface_problem(error: &PackageInterfaceSurfaceBuildError) -> DiagnosticInterfaceSymbolGraphProblem {
    match error {
        PackageInterfaceSurfaceBuildError::NonLibraryProduct => {
            DiagnosticInterfaceSymbolGraphProblem::SurfaceNonLibraryProduct
        }
        PackageInterfaceSurfaceBuildError::DependencyCountOverflow => {
            DiagnosticInterfaceSymbolGraphProblem::SurfaceDependencyCountOverflow
        }
        PackageInterfaceSurfaceBuildError::DuplicateDependencyPackage(package) => {
            DiagnosticInterfaceSymbolGraphProblem::SurfaceDuplicateDependencyPackage(
                bray_diagnostics::DiagnosticName::of(package),
            )
        }
        PackageInterfaceSurfaceBuildError::Identity(error) => {
            DiagnosticInterfaceSymbolGraphProblem::SurfaceIdentity(diagnostic_identity_problem(*error))
        }
        PackageInterfaceSurfaceBuildError::OverloadArmOutOfBounds(symbol) => {
            DiagnosticInterfaceSymbolGraphProblem::SurfaceOverloadArmOutOfBounds(symbol.raw())
        }
        PackageInterfaceSurfaceBuildError::InvalidOverload(symbol) => {
            DiagnosticInterfaceSymbolGraphProblem::SurfaceInvalidOverload(symbol.raw())
        }
        PackageInterfaceSurfaceBuildError::ExportOwnerOutOfBounds(owner) => {
            DiagnosticInterfaceSymbolGraphProblem::SurfaceExportOwnerOutOfBounds(owner.raw())
        }
        PackageInterfaceSurfaceBuildError::InvalidExportOwner(owner) => {
            DiagnosticInterfaceSymbolGraphProblem::SurfaceInvalidExportOwner(owner.raw())
        }
        PackageInterfaceSurfaceBuildError::ExportTargetOutOfBounds(target) => {
            DiagnosticInterfaceSymbolGraphProblem::SurfaceExportTargetOutOfBounds(target.raw())
        }
        PackageInterfaceSurfaceBuildError::DependencyOutOfBounds(dependency) => {
            DiagnosticInterfaceSymbolGraphProblem::SurfaceDependencyOutOfBounds(dependency.raw())
        }
        PackageInterfaceSurfaceBuildError::DependencyKeyPackageMismatch(dependency) => {
            DiagnosticInterfaceSymbolGraphProblem::SurfaceDependencyKeyPackageMismatch(dependency.raw())
        }
        PackageInterfaceSurfaceBuildError::CompilerKnownReExport(owner) => {
            DiagnosticInterfaceSymbolGraphProblem::SurfaceCompilerKnownReExport(owner.raw())
        }
        PackageInterfaceSurfaceBuildError::DuplicateExportName { owner, name } => {
            DiagnosticInterfaceSymbolGraphProblem::SurfaceDuplicateExportName {
                owner: owner.raw(),
                name: bray_diagnostics::DiagnosticName::of(name),
            }
        }
    }
}

const fn diagnostic_identity_problem(error: ImportedIdentitySurfaceError) -> DiagnosticInterfaceIdentitySurfaceProblem {
    match error {
        ImportedIdentitySurfaceError::Empty => DiagnosticInterfaceIdentitySurfaceProblem::Empty,
        ImportedIdentitySurfaceError::SymbolCountOverflow => {
            DiagnosticInterfaceIdentitySurfaceProblem::SymbolCountOverflow
        }
        ImportedIdentitySurfaceError::NonCanonicalSymbolId { expected, actual } => {
            DiagnosticInterfaceIdentitySurfaceProblem::NonCanonicalSymbolId {
                expected: expected.raw(),
                actual: actual.raw(),
            }
        }
        ImportedIdentitySurfaceError::MissingPackageRoot { actual } => {
            DiagnosticInterfaceIdentitySurfaceProblem::MissingPackageRoot { actual: diagnostic_symbol_kind(actual) }
        }
        ImportedIdentitySurfaceError::PackageRootHasContainer { container } => {
            DiagnosticInterfaceIdentitySurfaceProblem::PackageRootHasContainer { container: container.raw() }
        }
        ImportedIdentitySurfaceError::PackageIdentityMismatch { symbol } => {
            DiagnosticInterfaceIdentitySurfaceProblem::PackageIdentityMismatch { symbol: symbol.raw() }
        }
        ImportedIdentitySurfaceError::SymbolKindMismatch { symbol, declared, keyed } => {
            DiagnosticInterfaceIdentitySurfaceProblem::SymbolKindMismatch {
                symbol: symbol.raw(),
                declared: diagnostic_symbol_kind(declared),
                keyed: diagnostic_symbol_kind(keyed),
            }
        }
        ImportedIdentitySurfaceError::NonCanonicalSymbolOrder { previous, current } => {
            DiagnosticInterfaceIdentitySurfaceProblem::NonCanonicalSymbolOrder {
                previous: previous.raw(),
                current: current.raw(),
            }
        }
        ImportedIdentitySurfaceError::MissingContainer { symbol } => {
            DiagnosticInterfaceIdentitySurfaceProblem::MissingContainer { symbol: symbol.raw() }
        }
        ImportedIdentitySurfaceError::InvalidContainer { symbol, container } => {
            DiagnosticInterfaceIdentitySurfaceProblem::InvalidContainer {
                symbol: symbol.raw(),
                container: container.raw(),
            }
        }
        ImportedIdentitySurfaceError::ContainerKeyMismatch { symbol, container } => {
            DiagnosticInterfaceIdentitySurfaceProblem::ContainerKeyMismatch {
                symbol: symbol.raw(),
                container: container.raw(),
            }
        }
        ImportedIdentitySurfaceError::InvalidMember { symbol, container } => {
            DiagnosticInterfaceIdentitySurfaceProblem::InvalidMember {
                symbol: symbol.raw(),
                container: container.raw(),
            }
        }
        ImportedIdentitySurfaceError::InvalidPlace { symbol, place } => {
            DiagnosticInterfaceIdentitySurfaceProblem::InvalidPlace { symbol: symbol.raw(), place }
        }
        ImportedIdentitySurfaceError::UnexpectedRoot { symbol, kind } => {
            DiagnosticInterfaceIdentitySurfaceProblem::UnexpectedRoot {
                symbol: symbol.raw(),
                kind: diagnostic_symbol_kind(kind),
            }
        }
    }
}
