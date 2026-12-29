use std::sync::Arc;

use bray_base::{shared_slice, sorted_unique_shared_slice};
use bray_symbols::ExternalSymbolKey;

use crate::InterfaceDependency;

use super::{ImplementationTemplateSchemaRevision, PackageImplementationConfiguration};

/// Stable structural identity of one external declaration key.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct ImplementationExternalSymbolIdentity(ExternalSymbolKey);

impl ImplementationExternalSymbolIdentity {
    /// Derives a stable identity from a complete external symbol key.
    pub fn new(key: &ExternalSymbolKey) -> Self {
        // External keys are immutable Arc-backed identities retained by the specialization key.
        Self(key.clone())
    }

    /// Returns the complete structured external symbol key.
    pub const fn key(&self) -> &ExternalSymbolKey {
        &self.0
    }
}

/// Semantic category of one concrete generic specialization argument.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum ImplementationSpecializationArgumentKind {
    /// A fully resolved semantic type.
    Type,
    /// A fully evaluated constant value.
    Constant,
}

/// Stable structural identity of one concrete generic argument.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct ImplementationSpecializationArgument {
    kind: ImplementationSpecializationArgumentKind,
    identity: [u8; 32],
}

impl ImplementationSpecializationArgument {
    /// Creates one concrete argument identity.
    pub const fn new(kind: ImplementationSpecializationArgumentKind, identity: [u8; 32]) -> Self {
        Self { kind, identity }
    }

    /// Returns the semantic argument category.
    pub const fn kind(self) -> ImplementationSpecializationArgumentKind {
        self.kind
    }

    /// Returns the canonical structural identity.
    pub const fn identity(self) -> [u8; 32] {
        self.identity
    }
}

/// Exact selected implementation witness in one specialization key.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct ImplementationSpecializationWitness {
    definition: ImplementationExternalSymbolIdentity,
    substitution: Arc<[ImplementationSpecializationArgument]>,
}

impl ImplementationSpecializationWitness {
    /// Creates one exact selected witness.
    pub fn new(
        definition: ImplementationExternalSymbolIdentity,
        substitution: impl IntoIterator<Item = ImplementationSpecializationArgument>,
    ) -> Self {
        Self {
            definition,
            substitution: shared_slice(substitution),
        }
    }

    /// Returns the witness implementation declaration.
    pub const fn definition(&self) -> &ImplementationExternalSymbolIdentity {
        &self.definition
    }

    /// Returns the witness's ordered concrete substitution.
    pub fn substitution(&self) -> &[ImplementationSpecializationArgument] {
        &self.substitution
    }
}

/// Complete identity of one checked executable specialization and cache entry.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct PackageImplementationSpecializationKey {
    declaration: ImplementationExternalSymbolIdentity,
    substitution: Arc<[ImplementationSpecializationArgument]>,
    witnesses: Arc<[ImplementationSpecializationWitness]>,
    contextual_self: Option<ImplementationSpecializationWitness>,
    configuration: PackageImplementationConfiguration,
    template_schema_revision: ImplementationTemplateSchemaRevision,
    dependencies: Arc<[InterfaceDependency]>,
}

impl PackageImplementationSpecializationKey {
    /// Creates a specialization key from every semantic and code-generation input.
    pub fn new(
        declaration: ImplementationExternalSymbolIdentity,
        substitution: impl IntoIterator<Item = ImplementationSpecializationArgument>,
        witnesses: impl IntoIterator<Item = ImplementationSpecializationWitness>,
        configuration: PackageImplementationConfiguration,
        template_schema_revision: ImplementationTemplateSchemaRevision,
        dependencies: impl IntoIterator<Item = InterfaceDependency>,
    ) -> Self {
        Self {
            declaration,
            substitution: shared_slice(substitution),
            witnesses: sorted_unique_shared_slice(witnesses),
            contextual_self: None,
            configuration,
            template_schema_revision,
            dependencies: sorted_unique_shared_slice(dependencies),
        }
    }

    /// Selects the witness that supplies contextual `Self` for the default body of a trait member.
    pub fn with_contextual_self(mut self, witness: Option<ImplementationSpecializationWitness>) -> Self {
        self.contextual_self = witness;

        self
    }

    /// Returns the declaring external symbol identity.
    pub const fn declaration(&self) -> &ImplementationExternalSymbolIdentity {
        &self.declaration
    }

    /// Returns the canonical concrete substitution in parameter order.
    pub fn substitution(&self) -> &[ImplementationSpecializationArgument] {
        &self.substitution
    }

    /// Returns selected implementation witnesses in canonical order.
    pub fn witnesses(&self) -> &[ImplementationSpecializationWitness] {
        &self.witnesses
    }

    /// Returns the witness that supplies contextual `Self`, when the declaration is the default body of a trait member.
    pub const fn contextual_self(&self) -> Option<&ImplementationSpecializationWitness> {
        self.contextual_self.as_ref()
    }

    /// Returns the exact target, panic, and runtime configuration.
    pub const fn configuration(&self) -> &PackageImplementationConfiguration {
        &self.configuration
    }

    /// Returns the checked-template schema revision.
    pub const fn template_schema_revision(&self) -> ImplementationTemplateSchemaRevision {
        self.template_schema_revision
    }

    /// Returns every exact template dependency identity.
    pub fn dependencies(&self) -> &[InterfaceDependency] {
        &self.dependencies
    }

    /// Returns the content-addressed cache identity of this complete key.
    pub fn cache_identity(&self) -> [u8; 32] {
        super::codec::specialization_key_identity(self)
    }
}
