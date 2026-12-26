use bray_linker::{
    DeadStripPolicy, DebugLinkPolicy, LinkInput, LinkInputId, LinkInputKind, LinkInputMode, LinkInputProvenance,
    LinkInputSource, LinkPlan, LinkPlanBuilder, LinkPlanSelectionError, LinkPolicy, LinkStartupMode,
    LinkedArtifactKind, LinkedArtifactRequirement, LinkedProductKind, Linker, PlannedLinkedArtifact,
    SectionGarbageCollectionPolicy, StagingDestination, StagingDestinationId, StagingPathKey,
};

use super::{LinkPlanConstructionError, LinkStaging, ProductLinkInputs, StagedArtifact};
use crate::{ArtifactKind, EmissionPlan};

/// Plans an opaque member archive inside the existing library publication transaction.
pub fn construct_package_archive_plan(
    emission: &EmissionPlan,
    staging: &LinkStaging,
    members: &[StagedArtifact],
    inputs: &ProductLinkInputs,
    linker: &Linker,
) -> Result<LinkPlan, LinkPlanConstructionError> {
    let name = bray_target::TargetOutputName::for_native(
        inputs.target.object_format(),
        bray_target::TargetOutputKind::StaticLibrary,
    )
    .file_name("package-native-opaque")
    .expect("fixed native archive stem must be valid");

    let path = staging.directory().join(name);

    let destination = StagingDestination::try_new(
        StagingDestinationId::new(0),
        path,
        StagingPathKey::try_new("package-native-opaque").expect("fixed staging key must be valid"),
    )
    .map_err(LinkPlanConstructionError::InvalidOutputStaging)?;

    linker
        .select_plan(|driver| {
            let mut builder = LinkPlanBuilder::new(
                emission.request().product().clone(),
                LinkedProductKind::StaticLibrary,
                inputs.target.clone(),
                driver.clone(),
                LinkStartupMode::NotApplicable,
                LinkPolicy::new(
                    DeadStripPolicy::Preserve,
                    SectionGarbageCollectionPolicy::Preserve,
                    DebugLinkPolicy::None,
                    None,
                ),
            );

            for (ordinal, member) in members.iter().enumerate() {
                let planned = emission
                    .artifact(member.artifact())
                    .expect("archive member must belong to emission plan");

                let kind = match planned.id().kind() {
                    ArtifactKind::RelocatableObject => LinkInputKind::RelocatableObject,
                    ArtifactKind::BackendBitcode => LinkInputKind::Bitcode,
                    _ => {
                        return Err(LinkPlanConstructionError::UnsupportedStagedArtifact(member.artifact().clone()));
                    }
                };

                let ordinal = u32::try_from(ordinal).map_err(|_| LinkPlanConstructionError::InputOrdinalOverflow)?;

                builder.push_input(
                    LinkInput::try_new(
                        LinkInputId::new(ordinal),
                        kind,
                        LinkInputSource::file(member.path()),
                        LinkInputProvenance::Package(emission.request().product().package().clone()),
                        LinkInputMode::Ordinary,
                    )
                    .map_err(LinkPlanConstructionError::InvalidInput)?,
                );
            }

            builder.push_output(PlannedLinkedArtifact::new(
                LinkedArtifactKind::StaticLibrary,
                LinkedArtifactRequirement::Required,
                destination.clone(),
            ));

            builder.finish().map_err(LinkPlanConstructionError::InvalidLinkPlan)
        })
        .map_err(|error| match error {
            LinkPlanSelectionError::Construction(error) => error,
            LinkPlanSelectionError::Link(error) => LinkPlanConstructionError::Linker(error),
        })
}

/// Encodes objects in the GNU archive format, which LLVM's linkers read for ELF and COFF.
pub(super) fn object_archive(objects: &[(String, &[u8])]) -> Vec<u8> {
    fn member(archive: &mut Vec<u8>, name: &str, contents: &[u8]) {
        // Fixed times, owners and permissions keep the archive reproducible.
        let header = format!("{name:<16}{:<12}{:<6}{:<6}{:<8}{:<10}`\n", 0, 0, 0, 644, contents.len());

        assert_eq!(header.len(), 60, "archive member {name} must fit the fixed header fields");

        archive.extend_from_slice(header.as_bytes());
        archive.extend_from_slice(contents);

        // Members start at even offsets.
        if !contents.len().is_multiple_of(2) {
            archive.push(b'\n');
        }
    }

    let names = objects.iter().fold(String::new(), |names, (name, _)| names + name + "/\n");
    let mut archive = b"!<arch>\n".to_vec();
    let mut name_offset = 0;

    member(&mut archive, "//", names.as_bytes());

    for (name, contents) in objects {
        member(&mut archive, &format!("/{name_offset}"), contents);

        name_offset += name.len() + "/\n".len();
    }

    archive
}

#[cfg(test)]
mod tests {
    #[test]
    fn object_archives_keep_order_names_and_even_offsets() {
        let archive = super::object_archive(&[
            ("first-long-object-name.o".to_owned(), b"odd".as_slice()),
            ("second.o".to_owned(), b"even".as_slice()),
        ]);

        let expected = [
            "!<arch>\n",
            "//              0           0     0     644     36        `\n",
            "first-long-object-name.o/\nsecond.o/\n",
            "/0              0           0     0     644     3         `\n",
            "odd\n",
            "/26             0           0     0     644     4         `\n",
            "even",
        ]
        .concat();

        assert_eq!(String::from_utf8(archive).expect("the fixture archive is text"), expected);
    }
}
