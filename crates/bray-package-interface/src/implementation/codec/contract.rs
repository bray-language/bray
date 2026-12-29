use bray_base::StableDigestHasher;
use bray_symbols::PackageVersion;
use std::hash::Hasher;

use crate::decode::DecodeBudget;
use crate::{
    InterfaceContentHash, InterfaceLimit, InterfaceProductIdentity, InterfaceValidationContext,
    InterfaceValidationError, InterfaceValidationField, InterfaceValidationLimits, PackageInterfaceIdentity,
};
use bray_base::{WireEncoder, WireReader};

use super::super::{
    CURRENT_TEMPLATE_SCHEMA_REVISION, ImplementationExternalSymbolIdentity, ImplementationSpecializationWitness,
    PackageImplementationIdentity, PackageImplementationSpecializationKey,
};
use super::wire::{
    check_strictly_increasing, host_size, invalid_discriminant, product_kind_from_wire, product_kind_to_wire,
    read_arguments, read_dependency, read_package_identity, read_string, wire_error, write_arguments, write_dependency,
    write_string,
};
use crate::external_key::{read_external_key, write_external_key};

use super::configuration::{
    read_configuration, read_runtime_requirements, runtime_requirements_identity, write_configuration,
    write_runtime_requirements,
};

pub(in crate::implementation) fn encode_identity(identity: &PackageImplementationIdentity) -> Vec<u8> {
    let mut encoder = WireEncoder::new();
    let interface = identity.interface();

    write_string(&mut encoder, interface.package().as_str());
    write_string(&mut encoder, &interface.version().to_string());
    write_string(&mut encoder, interface.product().as_str());
    encoder.write_number(product_kind_to_wire(interface.kind()));
    write_string(&mut encoder, interface.public_surface().as_str());
    encoder.write_bytes(identity.interface_content_hash().as_bytes());
    encoder.write_u16(identity.language_revision().raw());
    encoder.write_u16(identity.template_schema_revision().raw());

    write_configuration(&mut encoder, identity.configuration());
    encoder.write_bytes(identity.runtime_requirements_identity());
    encoder.write_count(identity.runtime_requirements().len());

    for requirements in identity.runtime_requirements() {
        write_runtime_requirements(&mut encoder, requirements);
    }

    encoder.write_count(identity.dependencies().len());

    for dependency in identity.dependencies() {
        write_dependency(&mut encoder, dependency);
    }

    encoder.into_bytes()
}

pub(in crate::implementation) fn decode_identity(
    bytes: &[u8],
    limits: InterfaceValidationLimits,
) -> Result<PackageImplementationIdentity, InterfaceValidationError> {
    let mut reader = WireReader::new(bytes);
    let mut budget = DecodeBudget::new(limits);

    let package = read_package_identity(&mut reader, limits)?;

    let version_text = read_string(&mut reader, limits, InterfaceValidationField::PackageVersion)?;

    let version =
        PackageVersion::try_new(&version_text).ok_or_else(|| InterfaceValidationError::InvalidPackageVersion {
            context: crate::InterfaceValidationContext::Artifact,
            text: version_text.as_ref().into(),
        })?;

    let product =
        InterfaceProductIdentity::try_new(read_string(&mut reader, limits, InterfaceValidationField::ProductName)?)
            .expect("the string reader rejects an empty string");

    let kind = product_kind_from_wire(
        reader
            .read_number()
            .map_err(wire_error(InterfaceValidationField::ProductKind))?,
    )?;

    let public_surface = read_string(&mut reader, limits, InterfaceValidationField::PublicSurface)?;

    let interface = PackageInterfaceIdentity::try_new(package, version, product, kind, public_surface)
        .expect("the string reader rejects an empty public surface");

    let interface_content_hash = InterfaceContentHash::from_bytes(
        reader
            .read_array::<32>()
            .map_err(wire_error(InterfaceValidationField::ContentHash))?,
    );

    let language_revision = crate::InterfaceLanguageRevision::new(
        reader
            .read_u16()
            .map_err(wire_error(InterfaceValidationField::LanguageRevision))?,
    );

    let template_schema_revision = reader
        .read_u16()
        .map_err(wire_error(InterfaceValidationField::SchemaRevision))?;

    if template_schema_revision != CURRENT_TEMPLATE_SCHEMA_REVISION.raw() {
        return Err(schema_revision_mismatch(template_schema_revision));
    }

    let configuration = read_configuration(&mut reader, &mut budget)?;

    let expected_runtime_requirements_identity =
        reader.read_array::<32>().map_err(wire_error(InterfaceValidationField::Hash))?;

    let runtime_requirements_count = reader
        .read_number()
        .map_err(wire_error(InterfaceValidationField::RecordCount))?;

    limits.check(InterfaceLimit::RecordCount, u64::from(runtime_requirements_count))?;

    let runtime_requirements_count = host_size(InterfaceValidationField::RecordCount, runtime_requirements_count)?;

    let mut runtime_requirements = budget.allocate_items_with_minimum(
        &reader,
        InterfaceValidationContext::Artifact,
        InterfaceValidationField::RuntimeRequirements,
        runtime_requirements_count,
        11,
    )?;

    for _ in 0..runtime_requirements_count {
        runtime_requirements.push(read_runtime_requirements(&mut reader, &mut budget)?);
    }

    check_strictly_increasing(InterfaceValidationField::RuntimeRequirements, &runtime_requirements)?;

    let actual_runtime_requirements_identity = runtime_requirements_identity(runtime_requirements.iter());

    if actual_runtime_requirements_identity != expected_runtime_requirements_identity {
        return Err(InterfaceValidationError::RuntimeRequirementsIdentityMismatch {
            expected: expected_runtime_requirements_identity,
            actual: actual_runtime_requirements_identity,
        });
    }

    let dependency_count = reader
        .read_number()
        .map_err(wire_error(InterfaceValidationField::RecordCount))?;

    limits.check(InterfaceLimit::RecordCount, u64::from(dependency_count))?;

    let dependency_count = host_size(InterfaceValidationField::RecordCount, dependency_count)?;

    let mut dependencies = budget.allocate_items_with_minimum(
        &reader,
        InterfaceValidationContext::Artifact,
        InterfaceValidationField::Dependency,
        dependency_count,
        34,
    )?;

    for _ in 0..dependency_count {
        dependencies.push(read_dependency(&mut reader, limits)?);
    }

    reader.finish().map_err(wire_error(InterfaceValidationField::Value))?;

    check_strictly_increasing(InterfaceValidationField::Dependency, &dependencies)?;

    Ok(PackageImplementationIdentity::new(
        interface,
        interface_content_hash,
        language_revision,
        dependencies,
        configuration,
        runtime_requirements,
    ))
}

pub(in crate::implementation) fn encode_specialization_key(
    key: &PackageImplementationSpecializationKey,
    encoder: &mut WireEncoder,
) {
    write_external_key(encoder, key.declaration().key());
    write_arguments(encoder, key.substitution());
    encoder.write_count(key.witnesses().len());

    for witness in key.witnesses() {
        write_witness(encoder, witness);
    }

    encoder.write_u8(u8::from(key.contextual_self().is_some()));

    if let Some(witness) = key.contextual_self() {
        write_witness(encoder, witness);
    }

    write_configuration(encoder, key.configuration());
    encoder.write_u16(key.template_schema_revision().raw());
    encoder.write_count(key.dependencies().len());

    for dependency in key.dependencies() {
        write_dependency(encoder, dependency);
    }
}

pub(in crate::implementation) fn decode_specialization_key(
    reader: &mut WireReader<'_>,
    limits: InterfaceValidationLimits,
) -> Result<PackageImplementationSpecializationKey, InterfaceValidationError> {
    let mut budget = DecodeBudget::new(limits);

    let declaration = ImplementationExternalSymbolIdentity::new(&read_external_key(reader, &mut budget)?);

    let substitution = read_arguments(reader, &mut budget)?;

    let witness_count = reader
        .read_number()
        .map_err(wire_error(InterfaceValidationField::RecordCount))?;

    limits.check(InterfaceLimit::RecordCount, u64::from(witness_count))?;

    let witness_count = host_size(InterfaceValidationField::RecordCount, witness_count)?;

    let mut witnesses = budget.allocate_items_with_minimum(
        reader,
        InterfaceValidationContext::Artifact,
        InterfaceValidationField::Reference,
        witness_count,
        3,
    )?;

    for _ in 0..witness_count {
        witnesses.push(read_witness(reader, &mut budget)?);
    }

    check_strictly_increasing(InterfaceValidationField::Reference, &witnesses)?;

    let contextual_self = match reader.read_u8().map_err(wire_error(InterfaceValidationField::Reference))? {
        0 => None,
        1 => Some(read_witness(reader, &mut budget)?),
        actual => return Err(invalid_discriminant(InterfaceValidationField::Reference, u64::from(actual))),
    };

    let configuration = read_configuration(reader, &mut budget)?;

    let template_schema_revision = super::super::ImplementationTemplateSchemaRevision::new(
        reader
            .read_u16()
            .map_err(wire_error(InterfaceValidationField::SchemaRevision))?,
    );

    if template_schema_revision != CURRENT_TEMPLATE_SCHEMA_REVISION {
        return Err(schema_revision_mismatch(template_schema_revision.raw()));
    }

    let dependency_count = reader
        .read_number()
        .map_err(wire_error(InterfaceValidationField::RecordCount))?;

    limits.check(InterfaceLimit::RecordCount, u64::from(dependency_count))?;

    let dependency_count = host_size(InterfaceValidationField::RecordCount, dependency_count)?;

    let mut dependencies = budget.allocate_items_with_minimum(
        reader,
        InterfaceValidationContext::Artifact,
        InterfaceValidationField::Dependency,
        dependency_count,
        34,
    )?;

    for _ in 0..dependency_count {
        dependencies.push(read_dependency(reader, limits)?);
    }

    check_strictly_increasing(InterfaceValidationField::Dependency, &dependencies)?;

    Ok(PackageImplementationSpecializationKey::new(
        declaration,
        substitution,
        witnesses,
        configuration,
        template_schema_revision,
        dependencies,
    )
    .with_contextual_self(contextual_self))
}

fn write_witness(encoder: &mut WireEncoder, witness: &ImplementationSpecializationWitness) {
    write_external_key(encoder, witness.definition().key());
    write_arguments(encoder, witness.substitution());
}

fn read_witness(
    reader: &mut WireReader<'_>,
    budget: &mut DecodeBudget,
) -> Result<ImplementationSpecializationWitness, InterfaceValidationError> {
    let definition = ImplementationExternalSymbolIdentity::new(&read_external_key(reader, budget)?);

    Ok(ImplementationSpecializationWitness::new(
        definition,
        read_arguments(reader, budget)?,
    ))
}

pub(in crate::implementation) fn specialization_key_identity(key: &PackageImplementationSpecializationKey) -> [u8; 32] {
    let mut encoder = WireEncoder::new();

    encode_specialization_key(key, &mut encoder);

    let mut digest = StableDigestHasher::new();

    digest.write(b"bray.package-implementation.specialization.v2");
    digest.write(encoder.bytes());

    digest.finalize()
}

fn schema_revision_mismatch(actual: u16) -> InterfaceValidationError {
    InterfaceValidationError::Malformed {
        context: InterfaceValidationContext::Artifact,
        cause: crate::InterfaceMalformedCause::ValueMismatch {
            field: InterfaceValidationField::SchemaRevision,
            expected: u64::from(CURRENT_TEMPLATE_SCHEMA_REVISION.raw()),
            actual: u64::from(actual),
        },
    }
}

#[cfg(test)]
mod tests {
    use bray_base::{WireEncoder, WireReader};
    use bray_symbols::{ExternalSymbolKey, PackageIdentity};

    use super::{decode_specialization_key, encode_specialization_key};
    use crate::test_support::package_interface_export_bundle;
    use crate::{
        CURRENT_TEMPLATE_SCHEMA_REVISION, ImplementationExternalSymbolIdentity, ImplementationSpecializationArgument,
        ImplementationSpecializationArgumentKind, ImplementationSpecializationWitness, InterfaceValidationLimits,
        PackageImplementationSpecializationKey,
    };

    fn witness(argument: u8) -> ImplementationSpecializationWitness {
        let package = PackageIdentity::try_new("example.specialization").expect("the package name is valid");

        ImplementationSpecializationWitness::new(
            ImplementationExternalSymbolIdentity::new(&ExternalSymbolKey::package(package)),
            [ImplementationSpecializationArgument::new(
                ImplementationSpecializationArgumentKind::Type,
                [argument; 32],
            )],
        )
    }

    fn key(contextual_self: Option<ImplementationSpecializationWitness>) -> PackageImplementationSpecializationKey {
        let bundle = package_interface_export_bundle();

        PackageImplementationSpecializationKey::new(
            witness(0).definition().clone(),
            [],
            [witness(1)],
            bundle.implementation_configuration().clone(),
            CURRENT_TEMPLATE_SCHEMA_REVISION,
            [],
        )
        .with_contextual_self(contextual_self)
    }

    #[test]
    fn specialization_keys_keep_the_implementation_that_self_comes_from() {
        for contextual_self in [None, Some(witness(2))] {
            let key = key(contextual_self);
            let mut encoder = WireEncoder::new();

            encode_specialization_key(&key, &mut encoder);

            let bytes = encoder.into_bytes();
            let decoded = decode_specialization_key(&mut WireReader::new(&bytes), InterfaceValidationLimits::default());

            assert_eq!(decoded, Ok(key));
        }
    }

    #[test]
    fn specialization_identities_differ_by_the_implementation_that_self_comes_from() {
        let identities = [None, Some(witness(1)), Some(witness(2))].map(|witness| key(witness).cache_identity());

        assert_ne!(identities[0], identities[1]);
        assert_ne!(identities[1], identities[2]);
    }
}
