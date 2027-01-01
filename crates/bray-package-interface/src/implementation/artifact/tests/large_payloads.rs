use std::sync::Arc;

use bray_base::NonEmptySharedStr;
use bray_native_artifact::{
    NativeArtifactIndex, NativeDefinition, NativeDefinitionSelection, NativeUnit, NativeUnitKind, NativeUnitSummary,
};
use bray_symbols::{InterfaceSymbolId, NativeSymbolContract};
use bray_target::NativeTarget;

use crate::implementation::hash::compute_payload_hash;
use crate::{InterfaceExecutableTemplate, InterfaceValidationError, encode_package_interface};

use super::super::encoding::encode_artifact;
use super::super::{ARTIFACT_HASH_OFFSET, PackageImplementationArtifact};
use super::support::{artifact_fixture, generic_callable_owner, native_digest};

#[test]
fn concurrent_demands_share_one_lazily_decompressed_payload() {
    let fixture = artifact_fixture();
    let owner = generic_callable_owner(&fixture.bundle);

    let template =
        InterfaceExecutableTemplate::new(owner, bray_ir::MirExecutableTemplateId::ROOT, 1, vec![0_u8; 4_096])
            .unwrap_or_else(|| panic!("compressed executable payload must be valid"));

    let artifact = PackageImplementationArtifact::try_new(
        &fixture.interface,
        fixture.bundle.surface(),
        fixture.bundle.semantics(),
        fixture.bundle.implementation_configuration().clone(),
        [],
        [template],
        [],
    )
    .unwrap_or_else(|error| panic!("compressed artifact must validate: {error:?}"));

    let first_artifact = artifact.clone();
    let second_artifact = artifact.clone();

    let (first, second) = std::thread::scope(|scope| {
        let first = scope.spawn(|| {
            first_artifact
                .executable_template(owner, bray_ir::MirExecutableTemplateId::ROOT)
                .unwrap_or_else(|error| panic!("first demand must decode: {error:?}"))
                .unwrap_or_else(|| panic!("first demand must find the template"))
        });

        let second = scope.spawn(|| {
            second_artifact
                .executable_template(owner, bray_ir::MirExecutableTemplateId::ROOT)
                .unwrap_or_else(|error| panic!("second demand must decode: {error:?}"))
                .unwrap_or_else(|| panic!("second demand must find the template"))
        });

        (
            first.join().unwrap_or_else(|_| panic!("first demand must complete")),
            second.join().unwrap_or_else(|_| panic!("second demand must complete")),
        )
    });

    assert!(std::ptr::eq(first.payload(), second.payload()));
}

#[test]
fn opening_a_large_artifact_reads_only_its_metadata() {
    use std::io::{Seek, SeekFrom, Write};

    use crate::InterfaceSectionCompatibility;
    use crate::encoding::ImplementationPayloadEncoding;
    use crate::implementation::hash::{compute_metadata_hash, compute_payload_content_hash};

    let fixture = artifact_fixture();

    let identity = super::super::construction::implementation_identity(
        &fixture.interface,
        fixture.bundle.surface(),
        fixture.bundle.semantics(),
        fixture.bundle.implementation_configuration().clone(),
    );

    let bytes =
        encode_artifact(&identity, &[], &[], &[], None, &[], &[]).expect("fixture implementation artifact must encode");

    let artifact =
        PackageImplementationArtifact::try_from_bytes(bytes.clone()).expect("fixture from bytes must succeed");

    let original_offset =
        usize::try_from(u64::from_le_bytes(bytes[32..40].try_into().expect("fixture into must succeed")))
            .expect("fixture value must fit the requested representation");

    let mut header = bytes[..super::super::HEADER_LENGTH].to_vec();
    let mut directory_bytes = bytes[original_offset..].to_vec();
    let payload = vec![0; 16 * 1024 * 1024];
    let mut offset = original_offset;

    for ordinal in 1..=17_u8 {
        let mut entry = artifact.directory[0].clone();

        entry.owner = InterfaceSymbolId::new(u32::MAX);
        entry.raw_kind = u8::MAX;
        entry.kind = None;
        entry.compatibility = InterfaceSectionCompatibility::PreserveOpaque;
        entry.encoding = ImplementationPayloadEncoding::Raw;
        entry.discriminator = [ordinal; 32];
        entry.family_size = 0;
        entry.platform_service = None;
        entry.decoded_length = payload.len() as u64;
        entry.record_count = 1;
        entry.payload = offset..offset + payload.len();

        entry.content_hash = compute_payload_content_hash(entry.owner, entry.raw_kind, entry.discriminator, &payload);

        entry.checksum = compute_payload_hash(&entry, &payload);

        let mut encoded = bray_base::WireEncoder::new();

        encoded.write_u32(entry.owner.raw());
        encoded.write_u8(entry.raw_kind);
        encoded.write_u8(entry.compatibility.wire_value());
        encoded.write_u8(entry.encoding.wire_value());
        encoded.write_u8(0);
        encoded.write_u16(crate::InterfaceSectionRevision::CURRENT.raw());
        encoded.write_u16(0);
        encoded.write_bytes(&entry.discriminator);
        encoded.write_u32(0);
        encoded.write_u32(0);
        encoded.write_u64(offset as u64);
        encoded.write_u64(payload.len() as u64);
        encoded.write_u64(entry.decoded_length);
        encoded.write_u64(entry.record_count);
        encoded.write_bytes(&entry.checksum);
        encoded.write_bytes(&entry.content_hash);

        directory_bytes.extend_from_slice(encoded.bytes());
        offset = entry.payload.end;
    }

    let file_length = offset + directory_bytes.len();

    header[24..32].copy_from_slice(&(file_length as u64).to_le_bytes());
    header[32..40].copy_from_slice(&(offset as u64).to_le_bytes());
    header[40..48].copy_from_slice(&(directory_bytes.len() as u64).to_le_bytes());

    let metadata_hash =
        compute_metadata_hash(&header, &directory_bytes).expect("fixture `compute_metadata_hash` call must succeed");

    header[ARTIFACT_HASH_OFFSET..ARTIFACT_HASH_OFFSET + 32].copy_from_slice(&metadata_hash);

    let temporary = bray_testing::temporary_directory();
    let path = temporary.path().join("large.brayimpl");

    let mut file = std::fs::File::create(&path).expect("fixture `std::fs::File::create` call must succeed");

    file.write_all(&header).expect("fixture contents must be written completely");

    file.write_all(&bytes[super::super::HEADER_LENGTH..original_offset])
        .expect("fixture contents must be written completely");

    file.seek(SeekFrom::Start(offset as u64))
        .expect("fixture `seek` call must succeed");

    file.write_all(&directory_bytes)
        .expect("fixture contents must be written completely");

    file.sync_all().expect("fixture `sync_all` call must succeed");

    let loaded = PackageImplementationArtifact::try_open(&path).expect("fixture open must succeed");

    assert_eq!(loaded.identity(), artifact.identity());
    assert!(loaded.access_statistics().bytes_read < 16 * 1024);
    assert_eq!(loaded.access_statistics().bytes_decompressed, 0);

    loaded.verify_all().expect("fixture MIR must satisfy its structural contracts");

    assert!(loaded.decoded.iter().all(|cell| cell.get().is_none()));

    let mut digest = blake3::Hasher::new();

    digest.update(&header);
    digest.update(&bytes[super::super::HEADER_LENGTH..original_offset]);

    for _ in 0..17 {
        digest.update(&payload);
    }

    digest.update(&directory_bytes);

    let expected = *digest.finalize().as_bytes();
    let input = crate::PackageArtifactInput::file(&path, Some(expected));

    let loaded = input.load_implementation().expect("fixture implementation must load");

    assert_eq!(loaded.identity(), artifact.identity());
    assert_eq!(loaded.access_statistics().opens, 1);
    assert!(loaded.decoded.iter().all(|cell| cell.get().is_none()));

    assert_eq!(
        loaded.access_statistics().payload_bytes_hashed,
        file_length as u64
            + artifact.access_statistics().payload_bytes_hashed
            + artifact.directory[0].payload.len() as u64
    );

    file.seek(SeekFrom::Start(offset as u64 - 1))
        .expect("fixture `seek` call must succeed");

    file.write_all(&[1]).expect("fixture contents must be written completely");

    file.sync_all().expect("fixture `sync_all` call must succeed");

    let input = crate::PackageArtifactInput::file(&path, Some(expected));

    assert!(matches!(
        input.load_implementation(),
        Err(crate::PackageArtifactLoadError::Validation(
            InterfaceValidationError::ArtifactHashMismatch { .. }
        ))
    ));
}

#[test]
fn large_native_units_round_trip() {
    let fixture = artifact_fixture();

    let interface = encode_package_interface(&fixture.bundle).expect("fixture package interface must encode");

    let target = NativeTarget::for_identity(fixture.bundle.implementation_configuration().target())
        .expect("fixture `NativeTarget::for_identity` call must succeed");

    let payload: Arc<[u8]> = vec![7_u8; 24 * 1024 * 1024].into();
    let digest = native_digest(&payload);

    let index = NativeArtifactIndex::try_new(
        target,
        native_digest(b"producer"),
        [NativeUnit::new(
            digest,
            NativeUnitKind::OpaqueArchive,
            NativeUnitSummary::opaque([]),
            [],
        )],
        [],
    )
    .expect("fixture native artifact index must be valid");

    let encoded = index.encode();

    let artifact = PackageImplementationArtifact::try_from_export_bundle_with_native(
        &interface,
        &fixture.bundle,
        &encoded,
        &[(digest.bytes(), payload.clone())],
        &[],
    )
    .expect("fixture from export bundle with native must succeed");

    assert_eq!(
        artifact.native_artifact().expect("fixture `native_artifact` call must succeed"),
        Some(index)
    );

    assert_eq!(
        artifact
            .native_unit_bytes(digest.bytes())
            .expect("fixture `native_unit_bytes` call must succeed"),
        Some(payload)
    );

    artifact
        .verify_all()
        .expect("fixture MIR must satisfy its structural contracts");
}

#[test]
fn large_native_indexes_round_trip() {
    let fixture = artifact_fixture();

    let interface = encode_package_interface(&fixture.bundle).expect("fixture package interface must encode");

    let target = NativeTarget::for_identity(fixture.bundle.implementation_configuration().target())
        .expect("fixture `NativeTarget::for_identity` call must succeed");

    let payload: Arc<[u8]> = Arc::from(b"native unit".as_slice());
    let digest = native_digest(&payload);

    let definitions = (0..100_000u32)
        .map(|number| {
            let name = NonEmptySharedStr::try_new(format!("bray_instance_{number:0160x}"))
                .expect("fixture non empty shared str must be valid");

            NativeDefinition::new(
                NativeSymbolContract::new(
                    name,
                    None,
                    bray_symbols::NativeSymbolBinding::Strong,
                    bray_symbols::NativeSymbolPresence::Required,
                ),
                NativeDefinitionSelection::Ordinary,
            )
        })
        .collect::<Vec<_>>();

    let index = NativeArtifactIndex::try_new(
        target,
        native_digest(b"producer"),
        [NativeUnit::new(
            digest,
            NativeUnitKind::Object,
            NativeUnitSummary::Exact {
                definitions: definitions.into(),
                references: [].into(),
                roots: [].into(),
            },
            [],
        )],
        [],
    )
    .expect("fixture native artifact index must be valid");

    let encoded = index.encode();

    assert!(encoded.len() > 16 * 1024 * 1024);

    let artifact = PackageImplementationArtifact::try_from_export_bundle_with_native(
        &interface,
        &fixture.bundle,
        &encoded,
        &[(digest.bytes(), payload)],
        &[],
    )
    .expect("fixture from export bundle with native must succeed");

    assert_eq!(
        artifact.native_artifact().expect("fixture `native_artifact` call must succeed"),
        Some(index)
    );

    artifact
        .verify_all()
        .expect("fixture MIR must satisfy its structural contracts");
}

#[test]
fn native_unit_identity_authentication_is_shared_by_the_payload_cache() {
    let fixture = artifact_fixture();

    let interface = encode_package_interface(&fixture.bundle).expect("fixture package interface must encode");

    let target = NativeTarget::for_identity(fixture.bundle.implementation_configuration().target())
        .expect("fixture `NativeTarget::for_identity` call must succeed");

    let payload: Arc<[u8]> = Arc::from(b"native unit".as_slice());
    let digest = native_digest(&payload);

    let index = NativeArtifactIndex::try_new(
        target,
        native_digest(b"producer"),
        [NativeUnit::new(
            digest,
            NativeUnitKind::Object,
            NativeUnitSummary::opaque([]),
            [],
        )],
        [],
    )
    .expect("fixture native artifact index must be valid")
    .encode();

    let artifact = PackageImplementationArtifact::try_from_export_bundle_with_native(
        &interface,
        &fixture.bundle,
        &index,
        &[(digest.bytes(), Arc::clone(&payload))],
        &[],
    )
    .expect("fixture from export bundle with native must succeed");

    assert_eq!(
        artifact
            .native_unit_bytes(digest.bytes())
            .expect("fixture `native_unit_bytes` call must succeed")
            .expect("successful fixture query must contain its expected result"),
        payload
    );

    let first = artifact.access_statistics();

    assert_eq!(
        artifact
            .clone()
            .native_unit_bytes(digest.bytes())
            .expect("fixture `native_unit_bytes` call must succeed")
            .expect("successful fixture query must contain its expected result"),
        payload
    );

    assert_eq!(artifact.access_statistics(), first);
}

#[test]
fn large_bodies_round_trip() {
    let fixture = artifact_fixture();
    let owner = generic_callable_owner(&fixture.bundle);
    let length = 17 * 1024 * 1024;

    let template =
        InterfaceExecutableTemplate::new(owner, bray_ir::MirExecutableTemplateId::ROOT, 1, vec![0_u8; length])
            .unwrap_or_else(|| panic!("non-empty executable payload must be valid"));

    let artifact = PackageImplementationArtifact::try_new(
        &fixture.interface,
        fixture.bundle.surface(),
        fixture.bundle.semantics(),
        fixture.bundle.implementation_configuration().clone(),
        [],
        [template],
        [],
    )
    .unwrap_or_else(|error| panic!("a large body must be accepted: {error:?}"));

    let template = artifact
        .executable_template(owner, bray_ir::MirExecutableTemplateId::ROOT)
        .unwrap_or_else(|error| panic!("the body must decode: {error:?}"))
        .unwrap_or_else(|| panic!("the body must be present"));

    assert_eq!(template.payload().len(), length);
}
