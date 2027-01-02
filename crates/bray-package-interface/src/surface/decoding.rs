use std::str;
use std::sync::Arc;

use bray_symbols::{
    ImportedOverloadArm, ImportedSymbolIdentityInput, InterfaceSymbolId, PackageIdentity, PackageVersion, SymbolKind,
    SymbolName,
};

use super::encoding::has_parameter_name;
use super::{
    DependencyInterfaceId, InterfaceDependency, InterfaceProductIdentity, InterfaceReExport, InterfaceSymbolReference,
    PackageInterfaceIdentity, PackageInterfaceSurface,
};
use crate::decode::{invalid_discriminant, read_number, read_tag, wire_error};
use crate::external_key::{KeyText, read_identity, read_key};
use crate::framing::malformed;
use crate::semantic::decode_variant;
use crate::{
    InterfaceContentHash, InterfaceIntegerTarget, InterfaceMalformedCause, InterfaceSectionTag, InterfaceUtf8Failure,
    InterfaceValidationContext, InterfaceValidationError, InterfaceValidationField, ValidatedInterfaceSection,
    ValidatedPackageInterface,
};
use bray_base::WireReader;

pub(crate) fn decode_surface(
    interface: &ValidatedPackageInterface,
) -> Result<PackageInterfaceSurface, InterfaceValidationError> {
    let strings_section = required_section(interface, InterfaceSectionTag::Strings)?;
    let metadata_section = required_section(interface, InterfaceSectionTag::PackageMetadata)?;
    let dependencies_section = required_section(interface, InterfaceSectionTag::Dependencies)?;
    let symbols_section = required_section(interface, InterfaceSectionTag::SymbolIdentities)?;
    let overload_arms_section = required_section(interface, InterfaceSectionTag::OverloadArms)?;
    let re_exports_section = required_section(interface, InterfaceSectionTag::ReExports)?;

    decode_sections(IdentitySections {
        strings: strings_section,
        metadata: metadata_section,
        dependencies: dependencies_section,
        symbols: symbols_section,
        overload_arms: overload_arms_section,
        re_exports: re_exports_section,
    })
}

pub(super) struct IdentitySections<'bytes> {
    pub(super) strings: ValidatedInterfaceSection<'bytes>,
    pub(super) metadata: ValidatedInterfaceSection<'bytes>,
    pub(super) dependencies: ValidatedInterfaceSection<'bytes>,
    pub(super) symbols: ValidatedInterfaceSection<'bytes>,
    pub(super) overload_arms: ValidatedInterfaceSection<'bytes>,
    pub(super) re_exports: ValidatedInterfaceSection<'bytes>,
}

pub(super) fn decode_sections(
    sections: IdentitySections<'_>,
) -> Result<PackageInterfaceSurface, InterfaceValidationError> {
    let strings = decode_strings(sections.strings)?;
    let identity = decode_metadata(sections.metadata, &strings)?;
    let dependencies = decode_dependencies(sections.dependencies, &strings)?;
    let symbols = decode_symbols(sections.symbols, &strings)?;
    let overload_arms = decode_overload_arms(sections.overload_arms)?;
    let re_exports = decode_re_exports(sections.re_exports, &strings)?;

    validate_order(&dependencies, InterfaceSectionTag::Dependencies, |left, right| left < right)?;

    validate_order(&overload_arms, InterfaceSectionTag::OverloadArms, |left, right| {
        left.overload() <= right.overload()
    })?;

    validate_order(&re_exports, InterfaceSectionTag::ReExports, |left, right| left < right)?;

    PackageInterfaceSurface::try_new(identity, dependencies, symbols, overload_arms, re_exports)
        .map_err(|cause| InterfaceValidationError::SurfaceBuild { cause: Box::new(cause) })
}

fn required_section(
    interface: &ValidatedPackageInterface,
    tag: InterfaceSectionTag,
) -> Result<ValidatedInterfaceSection<'_>, InterfaceValidationError> {
    interface.section(tag).ok_or_else(|| {
        malformed(
            InterfaceValidationContext::Section(tag),
            InterfaceMalformedCause::SectionMissing,
        )
    })
}

pub(crate) fn decode_strings(
    section: ValidatedInterfaceSection<'_>,
) -> Result<Vec<Arc<str>>, InterfaceValidationError> {
    let context = section_context(section);

    let count = checked_count(section.record_count(), context, InterfaceValidationField::RecordCount)?;

    let mut reader = WireReader::new(section.bytes());

    let mut strings = crate::decode::allocate_items(&reader, context, InterfaceValidationField::String, count)?;

    for index in 0..count {
        let record_context = InterfaceValidationContext::Record { section: section.tag(), index: index as u64 };

        let raw_length = read_number(&mut reader, record_context, InterfaceValidationField::RecordLength)?;

        let length = usize::try_from(raw_length).map_err(|_| {
            numeric_overflow(
                record_context,
                InterfaceValidationField::RecordLength,
                u64::from(raw_length),
                InterfaceIntegerTarget::Usize,
            )
        })?;

        let offset = reader.position();

        let bytes = reader
            .read_bytes(length)
            .map_err(wire_error(record_context, InterfaceValidationField::String))?;

        let value = str::from_utf8(bytes).map_err(|cause| InterfaceValidationError::InvalidUtf8 {
            context: record_context,
            field: InterfaceValidationField::String,
            offset: offset as u64,
            length: length as u64,
            cause: cause
                .error_len()
                .map_or(InterfaceUtf8Failure::IncompleteSequence, |error_length| {
                    InterfaceUtf8Failure::InvalidSequence { error_length: Some(error_length as u64) }
                }),
        })?;

        if value.is_empty() {
            return Err(missing(record_context, InterfaceValidationField::String));
        }

        if strings.last().is_some_and(|previous: &Arc<str>| previous.as_ref() >= value) {
            return Err(malformed(
                record_context,
                InterfaceMalformedCause::OrderingViolation {
                    field: InterfaceValidationField::String,
                    previous: index.saturating_sub(1) as u64,
                    actual: index as u64,
                },
            ));
        }

        strings.push(Arc::from(value));
    }

    reader
        .finish()
        .map_err(wire_error(context, InterfaceValidationField::RecordPayload))?;

    Ok(strings)
}

pub(crate) fn decode_metadata(
    section: ValidatedInterfaceSection<'_>,
    strings: &[Arc<str>],
) -> Result<PackageInterfaceIdentity, InterfaceValidationError> {
    let context = section_context(section);

    if section.record_count() != 1 {
        return Err(malformed(
            context,
            InterfaceMalformedCause::ValueMismatch {
                field: InterfaceValidationField::RecordCount,
                expected: 1,
                actual: section.record_count(),
            },
        ));
    }

    let mut reader = WireReader::new(section.bytes());

    let package = package_identity(read_string(&mut reader, strings, context)?, context)?;
    let version = package_version(read_string(&mut reader, strings, context)?, context)?;
    let product = product_identity(read_string(&mut reader, strings, context)?);

    let kind = read_tag(&mut reader, context, InterfaceValidationField::ProductKind)?;
    let public_surface = read_string(&mut reader, strings, context)?;

    reader
        .finish()
        .map_err(wire_error(context, InterfaceValidationField::RecordPayload))?;

    Ok(
        PackageInterfaceIdentity::try_new(package, version, product, kind, Arc::clone(public_surface))
            .expect("the string table rejects an empty string"),
    )
}

pub(crate) fn decode_dependencies(
    section: ValidatedInterfaceSection<'_>,
    strings: &[Arc<str>],
) -> Result<Vec<InterfaceDependency>, InterfaceValidationError> {
    let context = section_context(section);

    let count = checked_count(section.record_count(), context, InterfaceValidationField::RecordCount)?;

    let mut reader = WireReader::new(section.bytes());

    let mut dependencies =
        crate::decode::allocate_items(&reader, context, InterfaceValidationField::Dependency, count)?;

    for index in 0..count {
        let record_context = record_context(section, index);

        let package = package_identity(read_string(&mut reader, strings, record_context)?, record_context)?;

        let product = product_identity(read_string(&mut reader, strings, record_context)?);

        let hash = InterfaceContentHash::from_bytes(
            reader
                .read_array::<32>()
                .map_err(wire_error(record_context, InterfaceValidationField::ContentHash))?,
        );

        dependencies.push(InterfaceDependency::new(package, product, hash));
    }

    reader
        .finish()
        .map_err(wire_error(context, InterfaceValidationField::RecordPayload))?;

    Ok(dependencies)
}

pub(crate) fn decode_symbols(
    section: ValidatedInterfaceSection<'_>,
    strings: &[Arc<str>],
) -> Result<Vec<ImportedSymbolIdentityInput>, InterfaceValidationError> {
    let context = section_context(section);

    let count = checked_count(section.record_count(), context, InterfaceValidationField::RecordCount)?;

    let mut reader = WireReader::new(section.bytes());

    let mut symbols = crate::decode::allocate_items(&reader, context, InterfaceValidationField::Identity, count)?;

    for index in 0..count {
        let record_context = record_context(section, index);

        let identity = read_identity(&mut reader, record_context, KeyText::Table(strings))?;
        let visibility = read_tag(&mut reader, record_context, InterfaceValidationField::Visibility)?;

        // Only the package has no container.
        let (container, place) = if identity.kind() == SymbolKind::Package {
            (None, 0)
        } else {
            let container = read_number(&mut reader, record_context, InterfaceValidationField::Container)?;
            let place = read_number(&mut reader, record_context, InterfaceValidationField::Place)?;

            (Some(InterfaceSymbolId::new(container)), place)
        };

        let symbol = ImportedSymbolIdentityInput::new(identity, container, place, visibility);

        let symbol = decode_trust(&mut reader, symbol, record_context)?;
        let symbol = decode_field_properties(&mut reader, symbol, record_context)?;

        symbols.push(decode_parameter_name(&mut reader, strings, symbol, record_context)?);
    }

    reader
        .finish()
        .map_err(wire_error(context, InterfaceValidationField::RecordPayload))?;

    Ok(symbols)
}

/// Decodes the name of a generic parameter that its place identifies.
fn decode_parameter_name(
    reader: &mut WireReader<'_>,
    strings: &[Arc<str>],
    symbol: ImportedSymbolIdentityInput,
    context: InterfaceValidationContext,
) -> Result<ImportedSymbolIdentityInput, InterfaceValidationError> {
    if !has_parameter_name(symbol.identity()) {
        return Ok(symbol);
    }

    let field = InterfaceValidationField::SymbolName;

    match read_number(reader, context, field)? {
        0 => Ok(symbol),
        1 => {
            let text = Arc::clone(read_string(reader, strings, context)?);

            SymbolName::try_new(text)
                .map(|name| symbol.with_parameter_name(name))
                .ok_or_else(|| malformed(context, InterfaceMalformedCause::InvalidValue { field }))
        }
        actual => Err(invalid_discriminant(context, field, actual)),
    }
}

/// Decodes whether a module is trusted, which only the record of a module has.
fn decode_trust(
    reader: &mut WireReader<'_>,
    symbol: ImportedSymbolIdentityInput,
    context: InterfaceValidationContext,
) -> Result<ImportedSymbolIdentityInput, InterfaceValidationError> {
    if symbol.kind() != SymbolKind::Module {
        return Ok(symbol);
    }

    let field = InterfaceValidationField::ModuleTrust;

    match read_number(reader, context, field)? {
        0 => Ok(symbol),
        1 => Ok(symbol.with_trust()),
        actual => Err(invalid_discriminant(context, field, actual)),
    }
}

/// Decodes the mutation and the call position, which only the record of a field has.
fn decode_field_properties(
    reader: &mut WireReader<'_>,
    symbol: ImportedSymbolIdentityInput,
    context: InterfaceValidationContext,
) -> Result<ImportedSymbolIdentityInput, InterfaceValidationError> {
    let kind = symbol.kind();

    if !kind.is_field() {
        return Ok(symbol);
    }

    let field = InterfaceValidationField::Mutation;

    let symbol = match read_number(reader, context, field)? {
        0 => symbol,
        1 => symbol.with_mutation(),
        actual => return Err(invalid_discriminant(context, field, actual)),
    };

    if kind != SymbolKind::UnionPayloadField {
        return Ok(symbol);
    }

    let field = InterfaceValidationField::Role;
    let actual = read_number(reader, context, field)?;
    let position = decode_variant(actual).ok_or_else(|| invalid_discriminant(context, field, actual))?;

    Ok(symbol.with_position(position))
}

pub(crate) fn decode_overload_arms(
    section: ValidatedInterfaceSection<'_>,
) -> Result<Vec<ImportedOverloadArm>, InterfaceValidationError> {
    let context = section_context(section);

    let count = checked_count(section.record_count(), context, InterfaceValidationField::RecordCount)?;

    let mut reader = WireReader::new(section.bytes());

    let mut arms = crate::decode::allocate_items(&reader, context, InterfaceValidationField::Reference, count)?;

    for index in 0..count {
        let record_context = record_context(section, index);

        let overload = read_number(&mut reader, record_context, InterfaceValidationField::Owner)?;
        let arm = read_number(&mut reader, record_context, InterfaceValidationField::Subject)?;

        arms.push(ImportedOverloadArm::new(
            InterfaceSymbolId::new(overload),
            InterfaceSymbolId::new(arm),
        ));
    }

    reader
        .finish()
        .map_err(wire_error(context, InterfaceValidationField::RecordPayload))?;

    Ok(arms)
}

pub(crate) fn decode_re_exports(
    section: ValidatedInterfaceSection<'_>,
    strings: &[Arc<str>],
) -> Result<Vec<InterfaceReExport>, InterfaceValidationError> {
    let context = section_context(section);

    let count = checked_count(section.record_count(), context, InterfaceValidationField::RecordCount)?;

    let mut reader = WireReader::new(section.bytes());

    let mut re_exports = crate::decode::allocate_items(&reader, context, InterfaceValidationField::Reference, count)?;

    for index in 0..count {
        let record_context = record_context(section, index);

        let owner = InterfaceSymbolId::new(read_number(&mut reader, record_context, InterfaceValidationField::Owner)?);

        let name = symbol_name(read_string(&mut reader, strings, record_context)?, record_context)?;

        let visibility = read_tag(&mut reader, record_context, InterfaceValidationField::Visibility)?;

        let actual = read_number(&mut reader, record_context, InterfaceValidationField::SymbolReferenceShape)?;

        let target = match actual {
            1 => InterfaceSymbolReference::Local(InterfaceSymbolId::new(read_number(
                &mut reader,
                record_context,
                InterfaceValidationField::Reference,
            )?)),
            2 => InterfaceSymbolReference::Dependency {
                dependency: DependencyInterfaceId::new(read_number(
                    &mut reader,
                    record_context,
                    InterfaceValidationField::Dependency,
                )?),
                key: read_key(&mut reader, KeyText::Table(strings))?,
            },
            3 => {
                let key = super::reference::decode_compiler_known_key(&mut reader, strings, record_context)?;

                let reference = crate::CompilerKnownSymbolReference::try_new(key)
                    .map_err(|error| malformed(record_context, error.into()))?;

                InterfaceSymbolReference::CompilerKnown(reference)
            }
            _ => {
                return Err(invalid_discriminant(
                    record_context,
                    InterfaceValidationField::SymbolReferenceShape,
                    actual,
                ));
            }
        };

        re_exports.push(InterfaceReExport::new(owner, name, target, visibility));
    }

    reader
        .finish()
        .map_err(wire_error(context, InterfaceValidationField::RecordPayload))?;

    Ok(re_exports)
}

pub(crate) fn read_string<'a>(
    reader: &mut WireReader<'_>,
    strings: &'a [Arc<str>],
    context: InterfaceValidationContext,
) -> Result<&'a Arc<str>, InterfaceValidationError> {
    let raw = read_number(reader, context, InterfaceValidationField::StringIndex)?;

    let index = usize::try_from(raw).map_err(|_| {
        numeric_overflow(
            context,
            InterfaceValidationField::StringIndex,
            u64::from(raw),
            InterfaceIntegerTarget::Usize,
        )
    })?;

    strings.get(index).ok_or_else(|| {
        malformed(
            context,
            InterfaceMalformedCause::InvalidReference {
                field: InterfaceValidationField::StringIndex,
                index: u64::from(raw),
                available: strings.len() as u64,
            },
        )
    })
}

fn package_identity(
    value: &Arc<str>,
    context: InterfaceValidationContext,
) -> Result<PackageIdentity, InterfaceValidationError> {
    PackageIdentity::try_new(Arc::clone(value)).ok_or_else(|| {
        malformed(
            context,
            InterfaceMalformedCause::InvalidValue { field: InterfaceValidationField::PackageName },
        )
    })
}

fn package_version(
    value: &str,
    context: InterfaceValidationContext,
) -> Result<PackageVersion, InterfaceValidationError> {
    PackageVersion::try_new(value)
        .ok_or_else(|| InterfaceValidationError::InvalidPackageVersion { context, text: value.into() })
}

fn product_identity(value: &Arc<str>) -> InterfaceProductIdentity {
    InterfaceProductIdentity::try_new(Arc::clone(value)).expect("the string table rejects an empty string")
}

fn symbol_name(value: &Arc<str>, context: InterfaceValidationContext) -> Result<SymbolName, InterfaceValidationError> {
    SymbolName::try_new(Arc::clone(value)).ok_or_else(|| {
        malformed(
            context,
            InterfaceMalformedCause::InvalidValue { field: InterfaceValidationField::SymbolName },
        )
    })
}

fn checked_count(
    count: u64,
    context: InterfaceValidationContext,
    field: InterfaceValidationField,
) -> Result<usize, InterfaceValidationError> {
    usize::try_from(count).map_err(|_| numeric_overflow(context, field, count, InterfaceIntegerTarget::Usize))
}

fn section_context(section: ValidatedInterfaceSection<'_>) -> InterfaceValidationContext {
    InterfaceValidationContext::Section(section.tag())
}

fn record_context(section: ValidatedInterfaceSection<'_>, index: usize) -> InterfaceValidationContext {
    InterfaceValidationContext::Record { section: section.tag(), index: index as u64 }
}

fn validate_order<T>(
    values: &[T],
    section: InterfaceSectionTag,
    in_order: impl Fn(&T, &T) -> bool,
) -> Result<(), InterfaceValidationError> {
    if let Some(index) = values.windows(2).position(|pair| !in_order(&pair[0], &pair[1])) {
        return Err(malformed(
            InterfaceValidationContext::Record { section, index: (index + 1) as u64 },
            InterfaceMalformedCause::OrderingViolation {
                field: InterfaceValidationField::Ordering,
                previous: index as u64,
                actual: (index + 1) as u64,
            },
        ));
    }

    Ok(())
}

pub(super) const fn missing(
    context: InterfaceValidationContext,
    field: InterfaceValidationField,
) -> InterfaceValidationError {
    malformed(context, InterfaceMalformedCause::Missing { field })
}

const fn numeric_overflow(
    context: InterfaceValidationContext,
    field: InterfaceValidationField,
    value: u64,
    target: InterfaceIntegerTarget,
) -> InterfaceValidationError {
    malformed(context, InterfaceMalformedCause::NumericOverflow { field, value, target })
}
