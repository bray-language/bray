/// Package-interface resource category reported by a validation diagnostic.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum DiagnosticInterfaceLimit {
    /// Number of package interfaces selected by one compilation.
    LoadedInterfaceCount,
    /// Number of symbols in all package interfaces selected by one compilation.
    ImportedSymbolCount,
    /// Semantic type nesting depth.
    SemanticTypeDepth,
}

impl DiagnosticInterfaceLimit {
    /// Returns the stable machine key for this resource category.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::LoadedInterfaceCount => "loaded_interface_count",
            Self::ImportedSymbolCount => "imported_symbol_count",
            Self::SemanticTypeDepth => "semantic_type_depth",
        }
    }
}

/// Package-interface section category reported by a validation diagnostic.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum DiagnosticInterfaceSection {
    /// String table.
    Strings,
    /// Package and product metadata.
    PackageMetadata,
    /// Dependency table.
    Dependencies,
    /// Symbol identities.
    SymbolIdentities,
    /// Containment and typed relationships.
    Relationships,
    /// Names that modules export for declarations of other modules.
    ReExports,
    /// Symbol directory.
    SymbolDirectory,
    /// Canonical semantic types.
    SemanticTypes,
    /// Constant values and templates.
    Constants,
    /// Constraints, contracts, effects, and capabilities.
    Contracts,
    /// Callable signatures, generic declarations, and parameter defaults.
    Declarations,
    /// Declaration-owned checked templates.
    DeclarationTemplates,
    /// Implementation and coherence records.
    Implementations,
    /// Target and ABI dependencies.
    TargetDependencies,
    /// Optional source provenance.
    SourceProvenance,
}

impl DiagnosticInterfaceSection {
    /// Returns the stable machine key for this section category.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Strings => "strings",
            Self::PackageMetadata => "package_metadata",
            Self::Dependencies => "dependencies",
            Self::SymbolIdentities => "symbol_identities",
            Self::Relationships => "relationships",
            Self::ReExports => "re_exports",
            Self::SymbolDirectory => "symbol_directory",
            Self::SemanticTypes => "semantic_types",
            Self::Constants => "constants",
            Self::Contracts => "contracts",
            Self::Declarations => "declarations",
            Self::DeclarationTemplates => "declaration_templates",
            Self::Implementations => "implementations",
            Self::TargetDependencies => "target_dependencies",
            Self::SourceProvenance => "source_provenance",
        }
    }
}
