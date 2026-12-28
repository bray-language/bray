use super::bundle::section;
use super::model::EncodedSemanticSection;
use crate::semantic::codec::common::{write_count, write_string, write_symbol_reference};
use crate::semantic::codec::record::encode_record_table;
use crate::semantic::codec::traversal::encode_value;
use crate::tag::WireTag;
use crate::{InterfaceSectionTag, InterfaceSemantics};
use bray_base::WireEncoder;
use bray_runtime_interface::{ProtectedFrameAbiOperation, RuntimeAbiVersion};

pub(super) fn encode_implementations(semantics: &InterfaceSemantics) -> EncodedSemanticSection {
    let mut encoder = WireEncoder::new();

    encode_record_table(&mut encoder, &semantics.implementations, encode_value);
    encode_record_table(&mut encoder, &semantics.conditional_overlaps, encode_value);

    section(
        InterfaceSectionTag::Implementations,
        semantics.implementations.len() + semantics.conditional_overlaps.len(),
        encoder,
    )
}

pub(super) fn encode_target_dependencies(semantics: &InterfaceSemantics) -> EncodedSemanticSection {
    let mut encoder = WireEncoder::new();

    encode_record_table(&mut encoder, &semantics.target_dependencies, encode_value);
    encode_record_table(&mut encoder, &semantics.abi_dependencies, encode_value);

    encode_record_table(&mut encoder, &semantics.runtime_requirements, |encoder, requirement| {
        write_symbol_reference(encoder, requirement.owner());
        write_count(encoder, requirement.frames().len());

        for frame in requirement.frames() {
            encoder.write_bytes(&frame.digest());
        }

        let requirements = requirement.requirements();

        write_version(encoder, requirements.abi_version());

        match requirements.frame_abi() {
            Some(frame_abi) => {
                encoder.write_number(1);

                for operation in ProtectedFrameAbiOperation::ALL {
                    write_version(encoder, frame_abi.operation(operation));
                }
            }
            None => encoder.write_number(0),
        }

        write_string(encoder, requirements.target().as_str());
        write_string(encoder, requirements.panic_abi().as_str());

        write_tags(encoder, requirements.capabilities());
        write_tags(encoder, requirements.lanes());
    });

    section(
        InterfaceSectionTag::TargetDependencies,
        semantics.target_dependencies.len() + semantics.abi_dependencies.len() + semantics.runtime_requirements.len(),
        encoder,
    )
}

fn write_version(encoder: &mut WireEncoder, version: RuntimeAbiVersion) {
    encoder.write_number(u32::from(version.major()));
    encoder.write_number(u32::from(version.minor()));
}

fn write_tags<T: Copy + WireTag>(encoder: &mut WireEncoder, values: &[T]) {
    write_count(encoder, values.len());

    for value in values {
        encoder.write_number(value.to_wire());
    }
}

pub(super) fn encode_provenance(semantics: &InterfaceSemantics) -> EncodedSemanticSection {
    let mut encoder = WireEncoder::new();

    for provenance in &*semantics.provenance {
        write_symbol_reference(&mut encoder, &provenance.symbol);
        write_string(&mut encoder, provenance.document.as_str());

        encoder.write_number(provenance.line);
    }

    section(InterfaceSectionTag::SourceProvenance, semantics.provenance.len(), encoder)
}
