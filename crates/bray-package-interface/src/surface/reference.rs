use std::sync::Arc;

use bray_symbols::{SymbolKey, SymbolOrdinal, SynthesizedSymbolKey, SynthesizedSymbolRole};

use super::decoding::read_string;
use super::model::MAXIMUM_COMPILER_KNOWN_KEY_COMPONENTS;
use crate::decode::{invalid_discriminant, read_number, read_optional_number, read_tag};
use crate::framing::malformed;
use crate::{
    InterfaceIntegerTarget, InterfaceMalformedCause, InterfaceValidationContext, InterfaceValidationError,
    InterfaceValidationField,
};
use bray_base::WireReader;

pub(super) fn decode_compiler_known_key(
    reader: &mut WireReader<'_>,
    strings: &[Arc<str>],
    context: InterfaceValidationContext,
) -> Result<SymbolKey, InterfaceValidationError> {
    let raw_count = read_number(reader, context, InterfaceValidationField::RecordCount)?;

    let count = usize::try_from(raw_count)
        .map_err(|_| numeric_overflow(context, InterfaceValidationField::RecordCount, u64::from(raw_count)))?;

    if count == 0 || count > MAXIMUM_COMPILER_KNOWN_KEY_COMPONENTS {
        return Err(malformed(
            context,
            InterfaceMalformedCause::CountMismatch {
                field: InterfaceValidationField::RecordCount,
                expected: MAXIMUM_COMPILER_KNOWN_KEY_COMPONENTS as u64,
                actual: count as u64,
            },
        ));
    }

    let mut key = None;

    for index in 0..count {
        let component_context = InterfaceValidationContext::ExternalSymbolKey { component: index as u64 };

        let shape = read_number(reader, component_context, InterfaceValidationField::SymbolKeyShape)?;

        key = Some(match shape {
            1 if index == 0 => {
                let declaration = bray_compiler_known::CompilerKnownDeclarationKey::try_new(Arc::clone(read_string(
                    reader,
                    strings,
                    component_context,
                )?))
                .ok_or_else(|| {
                    malformed(
                        component_context,
                        InterfaceMalformedCause::DeclarationRule {
                            rule: bray_diagnostics::DiagnosticInterfaceDeclarationRule::CompilerKnownKeyNotIdentifier,
                            subject: None,
                        },
                    )
                })?;

                let kind = read_tag(reader, component_context, InterfaceValidationField::SymbolKind)?;

                SymbolKey::compiler_known_declaration(declaration, kind).ok_or_else(|| {
                    malformed(
                        component_context,
                        InterfaceMalformedCause::DeclarationRule {
                            rule: bray_diagnostics::DiagnosticInterfaceDeclarationRule::CompilerKnownDeclarationKind,
                            subject: None,
                        },
                    )
                })?
            }
            2 if index > 0 => {
                let subject = key.ok_or_else(|| {
                    malformed(
                        component_context,
                        InterfaceMalformedCause::Missing { field: InterfaceValidationField::Subject },
                    )
                })?;

                let role: SynthesizedSymbolRole = read_tag(reader, component_context, InterfaceValidationField::Role)?;

                let ordinal = read_optional_number(reader, component_context, InterfaceValidationField::Ordinal)?
                    .map(SymbolOrdinal::new);

                let synthesized = SynthesizedSymbolKey::try_new(role, subject, ordinal)
                    .map_err(|error| malformed(component_context, error.into()))?;

                SymbolKey::synthesized(synthesized)
            }
            _ => {
                return Err(invalid_discriminant(
                    component_context,
                    InterfaceValidationField::SymbolKeyShape,
                    shape,
                ));
            }
        });
    }

    key.ok_or_else(|| {
        malformed(
            context,
            InterfaceMalformedCause::Missing { field: InterfaceValidationField::Identity },
        )
    })
}

const fn numeric_overflow(
    context: InterfaceValidationContext,
    field: InterfaceValidationField,
    value: u64,
) -> InterfaceValidationError {
    malformed(
        context,
        InterfaceMalformedCause::NumericOverflow {
            field,
            value,
            target: InterfaceIntegerTarget::Usize,
        },
    )
}
