use bray_native_artifact::{
    NativeArtifactIndex, NativeContentDigest, NativeIndexError, NativeUnit, NativeUnitKind, NativeUnitSummary,
    WireError,
};
use bray_symbols::InterfaceSymbolId;

use crate::InterfaceValidationError;
use crate::implementation::identity::CURRENT_TEMPLATE_SCHEMA_REVISION;
use crate::implementation::payload::decode_native_binding;

use super::{ImplementationPayloadKind, PackageImplementationArtifact};

impl PackageImplementationArtifact {
    /// Returns the index of the native units in this package.
    pub fn native_artifact(&self) -> Result<Option<NativeArtifactIndex>, PackageNativeArtifactError> {
        self.native_index.get_or_init(|| self.decode_native_index()).clone()
    }

    fn decode_native_index(&self) -> Result<Option<NativeArtifactIndex>, PackageNativeArtifactError> {
        let Some(bytes) = self.native_index_bytes()? else {
            return Ok(None);
        };

        let target = bray_target::NativeTarget::for_identity(self.identity().configuration().target())
            .ok_or(PackageNativeArtifactError::UnsupportedTarget)?;

        let index = NativeArtifactIndex::decode_authenticated(&bytes, target)?;

        for unit in index.units() {
            if self
                .entry(
                    InterfaceSymbolId::new(0),
                    ImplementationPayloadKind::NativeUnit,
                    unit.digest().bytes(),
                )
                .is_none()
            {
                return Err(PackageNativeArtifactError::MissingUnit(unit.digest()));
            }
        }

        Ok(Some(index))
    }

    pub(super) fn validate_native_inventory(&self) -> Result<(), PackageNativeArtifactError> {
        let index = self.native_artifact()?;

        for entry in self
            .directory
            .iter()
            .filter(|entry| entry.kind == Some(ImplementationPayloadKind::NativeUnit))
        {
            let index = index.as_ref().ok_or(PackageNativeArtifactError::MissingIndex)?;

            if index
                .units()
                .binary_search_by_key(&NativeContentDigest::new(entry.discriminator), NativeUnit::digest)
                .is_err()
            {
                return Err(PackageNativeArtifactError::UnindexedUnit(entry.discriminator));
            }
        }

        Ok(())
    }

    pub(super) fn validate_native_binding(
        &self,
        binding: &crate::InterfaceNativeBinding,
    ) -> Result<(), PackageNativeArtifactError> {
        let index = self.native_artifact()?.ok_or(PackageNativeArtifactError::MissingIndex)?;

        let unit = index
            .units()
            .binary_search_by_key(&NativeContentDigest::new(binding.unit()), NativeUnit::digest)
            .ok()
            .and_then(|position| index.units().get(position))
            .ok_or(PackageNativeArtifactError::InvalidBinding(binding.owner()))?;

        if binding.key().template_schema_revision() != CURRENT_TEMPLATE_SCHEMA_REVISION
            || binding.key().configuration() != self.identity().configuration()
            || binding.key().dependencies() != self.identity().dependencies()
            || index.target().codegen_symbol_name(binding.symbol()).is_none_or(str::is_empty)
            || !symbol_in_unit(unit, binding.symbol())
        {
            return Err(PackageNativeArtifactError::InvalidBinding(binding.owner()));
        }

        Ok(())
    }

    /// Decodes all source-definition bindings for native import validation and later selection.
    pub fn native_bindings(&self) -> Result<Vec<crate::InterfaceNativeBinding>, PackageNativeArtifactError> {
        let mut bindings = Vec::new();

        for (index, entry) in self.directory.iter().enumerate() {
            if entry.kind != Some(ImplementationPayloadKind::NativeBinding) {
                continue;
            }

            let payload = self.payload(index, entry)?;
            let binding = decode_native_binding(entry.owner, &payload, self.limits)?;

            if binding.key().cache_identity() != entry.discriminator {
                return Err(PackageNativeArtifactError::InvalidBinding(entry.owner));
            }

            bindings.push(binding);
        }

        Ok(bindings)
    }
}

fn symbol_in_unit(unit: &NativeUnit, symbol: &str) -> bool {
    match unit.summary() {
        NativeUnitSummary::Exact { definitions, .. } => definitions
            .iter()
            .any(|definition| definition.symbol().name().as_str() == symbol),
        NativeUnitSummary::Opaque { .. } => unit.kind() == NativeUnitKind::OpaqueArchive,
        NativeUnitSummary::LazyArchive { provided, .. } => provided.iter().any(|name| name.as_str() == symbol),
    }
}

/// Exact corruption or mismatch in embedded native package metadata.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub enum PackageNativeArtifactError {
    /// The enclosing package implementation has invalid bytes.
    Validation(InterfaceValidationError),
    /// The neutral native index is invalid.
    Index(NativeIndexError),
    /// The package target has no native artifact representation.
    UnsupportedTarget,
    /// Native payloads are present without their index.
    MissingIndex,
    /// An indexed physical unit is absent.
    MissingUnit(NativeContentDigest),
    /// A physical unit is not named by the index.
    UnindexedUnit([u8; 32]),
    /// A source binding does not match the indexed unit.
    InvalidBinding(InterfaceSymbolId),
}

impl From<InterfaceValidationError> for PackageNativeArtifactError {
    fn from(error: InterfaceValidationError) -> Self {
        Self::Validation(error)
    }
}

impl From<NativeIndexError> for PackageNativeArtifactError {
    fn from(error: NativeIndexError) -> Self {
        Self::Index(error)
    }
}

impl PackageNativeArtifactError {
    /// Converts the exact native import failure to a locale-neutral validation cause.
    pub fn into_diagnostic_failure(self) -> bray_diagnostics::DiagnosticInterfaceValidationFailure {
        use bray_diagnostics::DiagnosticNativeArtifactCause as Cause;

        let mut unit = None;
        let mut expected = None;
        let mut actual = None;
        let mut owner = None;
        let mut expected_target = None;
        let mut actual_target = None;
        let mut path = None;
        let mut io_error_kind = None;

        let cause = match self {
            Self::Validation(error) => return error.into_diagnostic_failure(),
            Self::UnsupportedTarget => Cause::UnsupportedTarget,
            Self::MissingIndex => Cause::MissingIndex,
            Self::MissingUnit(digest) => {
                unit = Some(digest.bytes());

                Cause::MissingUnit
            }
            Self::UnindexedUnit(digest) => {
                unit = Some(digest);

                Cause::UnindexedUnit
            }
            Self::InvalidBinding(symbol) => {
                owner = Some(symbol.raw());

                Cause::InvalidBinding
            }
            Self::Index(error) => match error {
                NativeIndexError::SizeLimitExceeded => Cause::IndexSizeLimitExceeded,
                NativeIndexError::Wire(wire) => match wire {
                    WireError::UnsupportedSchema => Cause::IndexUnsupportedSchema,
                    WireError::Truncated => {
                        Cause::IndexMalformed(bray_diagnostics::DiagnosticDocumentParseKind::UnexpectedEnd)
                    }
                    WireError::InvalidValue | WireError::InvalidText { .. } => {
                        Cause::IndexMalformed(bray_diagnostics::DiagnosticDocumentParseKind::Schema)
                    }
                    WireError::InvalidTarget => Cause::IndexInvalidTarget,
                    WireError::InvalidSymbol => Cause::IndexInvalidSymbol,
                },
                NativeIndexError::IndexDigestMismatch { expected: declared, actual: computed } => {
                    expected = Some(declared.bytes());
                    actual = Some(computed.bytes());

                    Cause::IndexDigestMismatch
                }
                NativeIndexError::PayloadDigestMismatch { expected: declared, actual: computed } => {
                    expected = Some(declared.bytes());
                    actual = Some(computed.bytes());

                    Cause::PayloadDigestMismatch
                }
                NativeIndexError::WrongTarget { expected, actual } => {
                    expected_target = Some(bray_diagnostics::DiagnosticName::of(&expected));
                    actual_target = Some(bray_diagnostics::DiagnosticName::of(&actual));

                    Cause::WrongTarget
                }
                NativeIndexError::WrongProducer { expected: required, actual: supplied } => {
                    expected = Some(required.bytes());
                    actual = Some(supplied.bytes());

                    Cause::WrongProducer
                }
                NativeIndexError::Read { path: failed_path, kind } => {
                    path = Some(failed_path);
                    io_error_kind = Some(bray_diagnostics::DiagnosticIoErrorKind::from(kind));

                    Cause::ReadFailure
                }
                NativeIndexError::DuplicateUnit(digest) => {
                    unit = Some(digest.bytes());

                    Cause::DuplicateUnit
                }
                NativeIndexError::InvalidSummary(digest) => {
                    unit = Some(digest.bytes());

                    Cause::InvalidSummary
                }
                NativeIndexError::DuplicateDefinition(digest) => {
                    unit = Some(digest.bytes());

                    Cause::DuplicateDefinition
                }
                NativeIndexError::InvalidAssociation(digest) => {
                    unit = Some(digest.bytes());

                    Cause::InvalidAssociation
                }
                NativeIndexError::NoncanonicalSummary(digest) => {
                    unit = Some(digest.bytes());

                    Cause::NoncanonicalSummary
                }
                NativeIndexError::MissingCoRetentionMember(digest) => {
                    unit = Some(digest.bytes());

                    Cause::MissingCoRetentionMember
                }
                NativeIndexError::DuplicateCoRetentionGroup => Cause::DuplicateCoRetentionGroup,
                NativeIndexError::InvalidCoRetentionGroup => Cause::InvalidCoRetentionGroup,
            },
        };

        bray_diagnostics::DiagnosticInterfaceValidationFailure::NativeArtifact {
            cause,
            unit,
            expected,
            actual,
            owner,
            expected_target,
            actual_target,
            path,
            io_error_kind,
        }
    }
}
