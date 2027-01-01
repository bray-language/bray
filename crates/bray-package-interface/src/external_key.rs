use std::sync::Arc;

use bray_diagnostics::DiagnosticInterfaceDeclarationRule as DeclarationRule;
use bray_symbols::{
    ExternalDeclarationIdentity, ExternalSymbolIdentity, ExternalSymbolKey, ModulePathKey, PackageIdentity, SymbolKind,
    SymbolName, SymbolOrdinal, SynthesizedSymbolRole,
};

use crate::decode::{invalid_discriminant, read_number, read_optional_number, read_tag, wire_error};
use crate::framing::malformed;
use crate::tag::WireTag;
use crate::{
    InterfaceIntegerTarget, InterfaceMalformedCause, InterfaceUtf8Failure, InterfaceValidationContext,
    InterfaceValidationError, InterfaceValidationField,
};
use bray_base::{WireEncoder, WireReader};

/// Where the text of a key is.
#[derive(Clone, Copy)]
pub(crate) enum KeyText<'strings> {
    /// In the key.
    Inline,
    /// In a table, and the key has its positions.
    Table(&'strings [Arc<str>]),
}

impl KeyText<'_> {
    fn read(
        self,
        reader: &mut WireReader<'_>,
        context: InterfaceValidationContext,
        field: InterfaceValidationField,
    ) -> Result<Arc<str>, InterfaceValidationError> {
        match self {
            Self::Inline => read_string(reader, context, field),
            // The key shares the text of the table.
            Self::Table(strings) => crate::surface::read_string(reader, strings, context).cloned(),
        }
    }
}

/// Writes a key with its text inline.
pub(crate) fn write_external_key(encoder: &mut WireEncoder, key: &ExternalSymbolKey) {
    write_key(encoder, key, &mut write_string);
}

/// Writes a key whose text `write_text` writes.
pub(crate) fn write_key(
    encoder: &mut WireEncoder,
    key: &ExternalSymbolKey,
    write_text: &mut impl FnMut(&mut WireEncoder, &str),
) {
    let mut components: Vec<_> = key.ancestors().map(ExternalSymbolKey::identity).collect();

    components.reverse();

    encoder.write_count(components.len());

    for component in components {
        write_identity(encoder, component, write_text);
    }
}

/// Writes what identifies a symbol among the symbols of its owner.
pub(crate) fn write_identity(
    encoder: &mut WireEncoder,
    identity: &ExternalSymbolIdentity,
    write_text: &mut impl FnMut(&mut WireEncoder, &str),
) {
    match identity {
        ExternalSymbolIdentity::Package(package) => {
            encoder.write_number(1);
            write_text(encoder, package.as_str());
        }
        ExternalSymbolIdentity::Module(path) => {
            encoder.write_number(2);
            encoder.write_count(path.segments().len());

            for segment in path.segments() {
                write_text(encoder, segment);
            }
        }
        ExternalSymbolIdentity::Declaration { kind, identity } => {
            encoder.write_number(3);
            encoder.write_number(kind.to_wire());

            match identity {
                ExternalDeclarationIdentity::Name(name) => {
                    encoder.write_number(1);
                    write_text(encoder, name.as_str());
                }
                ExternalDeclarationIdentity::Ordinal(ordinal) => {
                    encoder.write_number(2);
                    encoder.write_number(ordinal.raw());
                }
            }
        }
        ExternalSymbolIdentity::Synthesized { role, ordinal } => {
            encoder.write_number(4);
            encoder.write_number(role.to_wire());
            encoder.write_optional_number(ordinal.map(SymbolOrdinal::raw));
        }
    }
}

/// Reads a key with its text inline.
pub(crate) fn read_external_key(reader: &mut WireReader<'_>) -> Result<ExternalSymbolKey, InterfaceValidationError> {
    read_key(reader, KeyText::Inline)
}

/// Reads a key.
pub(crate) fn read_key(
    reader: &mut WireReader<'_>,
    text: KeyText<'_>,
) -> Result<ExternalSymbolKey, InterfaceValidationError> {
    let root_context = InterfaceValidationContext::ExternalSymbolKey { component: 0 };
    let count = read_count(reader, root_context, InterfaceValidationField::RecordCount)?;
    let mut key = None;

    for component in 0..count {
        let context = InterfaceValidationContext::ExternalSymbolKey { component: component as u64 };
        let identity = read_identity(reader, context, text)?;

        key = Some(extend_key(key, identity, context)?);
    }

    key.ok_or_else(|| {
        malformed(
            root_context,
            InterfaceMalformedCause::Missing { field: InterfaceValidationField::Identity },
        )
    })
}

fn extend_key(
    owner: Option<ExternalSymbolKey>,
    identity: ExternalSymbolIdentity,
    context: InterfaceValidationContext,
) -> Result<ExternalSymbolKey, InterfaceValidationError> {
    let cause = match (&owner, &identity) {
        (None, ExternalSymbolIdentity::Package(_)) => None,
        (Some(_), ExternalSymbolIdentity::Package(_)) => Some(rule(DeclarationRule::PackageKeyContainer)),
        (None, _) => Some(InterfaceMalformedCause::Missing { field: InterfaceValidationField::Owner }),
        (Some(owner), ExternalSymbolIdentity::Module(_)) if owner.kind() != SymbolKind::Package => {
            Some(rule(DeclarationRule::ModuleOwnerNotPackage))
        }
        (Some(_), _) => None,
    };

    if let Some(cause) = cause {
        return Err(malformed(context, cause));
    }

    Ok(ExternalSymbolKey::new(owner, identity).expect("a decoded identity with a valid owner forms a key"))
}

/// Reads what identifies a symbol among the symbols of its owner.
pub(crate) fn read_identity(
    reader: &mut WireReader<'_>,
    context: InterfaceValidationContext,
    text: KeyText<'_>,
) -> Result<ExternalSymbolIdentity, InterfaceValidationError> {
    let form = read_number(reader, context, InterfaceValidationField::SymbolKeyShape)?;

    match form {
        1 => {
            let field = InterfaceValidationField::PackageName;

            PackageIdentity::try_new(text.read(reader, context, field)?)
                .map(ExternalSymbolIdentity::Package)
                .ok_or_else(|| malformed(context, InterfaceMalformedCause::InvalidValue { field }))
        }
        2 => {
            let count = read_count(reader, context, InterfaceValidationField::RecordCount)?;

            if count == 0 {
                let field = InterfaceValidationField::ModulePath;

                return Err(malformed(context, InterfaceMalformedCause::Missing { field }));
            }

            let mut segments =
                crate::decode::allocate_items(reader, context, InterfaceValidationField::RecordPayload, count)?;

            for _ in 0..count {
                segments.push(text.read(reader, context, InterfaceValidationField::String)?);
            }

            ModulePathKey::try_new(segments)
                .map(ExternalSymbolIdentity::Module)
                .map_err(|error| malformed(context, error.into()))
        }
        3 => {
            let kind = read_tag(reader, context, InterfaceValidationField::SymbolKind)?;
            let identity = read_declaration_identity(reader, context, text)?;
            let identity = ExternalSymbolIdentity::Declaration { kind, identity };

            if !identity.is_valid() {
                return Err(malformed(context, rule(DeclarationRule::ExternalDeclarationKind)));
            }

            Ok(identity)
        }
        4 => {
            let role: SynthesizedSymbolRole = read_tag(reader, context, InterfaceValidationField::Role)?;

            let ordinal =
                read_optional_number(reader, context, InterfaceValidationField::Ordinal)?.map(SymbolOrdinal::new);

            role.check_ordinal(ordinal).map_err(|error| malformed(context, error.into()))?;

            Ok(ExternalSymbolIdentity::Synthesized { role, ordinal })
        }
        actual => Err(invalid_discriminant(context, InterfaceValidationField::SymbolKeyShape, actual)),
    }
}

fn read_declaration_identity(
    reader: &mut WireReader<'_>,
    context: InterfaceValidationContext,
    text: KeyText<'_>,
) -> Result<ExternalDeclarationIdentity, InterfaceValidationError> {
    let field = InterfaceValidationField::DeclarationIdentityShape;

    match read_number(reader, context, field)? {
        1 => {
            let field = InterfaceValidationField::SymbolName;

            SymbolName::try_new(text.read(reader, context, field)?)
                .map(ExternalDeclarationIdentity::Name)
                .ok_or_else(|| malformed(context, InterfaceMalformedCause::InvalidValue { field }))
        }
        2 => read_number(reader, context, InterfaceValidationField::Ordinal)
            .map(|ordinal| ExternalDeclarationIdentity::Ordinal(SymbolOrdinal::new(ordinal))),
        actual => Err(invalid_discriminant(context, field, actual)),
    }
}

const fn rule(rule: DeclarationRule) -> InterfaceMalformedCause {
    InterfaceMalformedCause::DeclarationRule { rule, subject: None }
}

fn read_count(
    reader: &mut WireReader<'_>,
    context: InterfaceValidationContext,
    field: InterfaceValidationField,
) -> Result<usize, InterfaceValidationError> {
    let count = reader.read_number().map_err(wire_error(context, field))?;

    usize::try_from(count).map_err(|_| InterfaceValidationError::Malformed {
        context,
        cause: InterfaceMalformedCause::NumericOverflow {
            field,
            value: u64::from(count),
            target: InterfaceIntegerTarget::Usize,
        },
    })
}

fn write_string(encoder: &mut WireEncoder, value: &str) {
    encoder.write_count(value.len());
    encoder.write_bytes(value.as_bytes());
}

fn read_string(
    reader: &mut WireReader<'_>,
    context: InterfaceValidationContext,
    field: InterfaceValidationField,
) -> Result<Arc<str>, InterfaceValidationError> {
    let length = reader.read_number().map_err(wire_error(context, field))?;

    let length = usize::try_from(length).map_err(|_| InterfaceValidationError::Malformed {
        context,
        cause: InterfaceMalformedCause::NumericOverflow {
            field,
            value: u64::from(length),
            target: InterfaceIntegerTarget::Usize,
        },
    })?;

    let offset = reader.position();

    let bytes = reader.read_bytes(length).map_err(wire_error(context, field))?;

    let value = std::str::from_utf8(bytes).map_err(|error| InterfaceValidationError::InvalidUtf8 {
        context,
        field,
        offset: (offset + error.valid_up_to()) as u64,
        length: length as u64,
        cause: match error.error_len() {
            Some(error_length) => InterfaceUtf8Failure::InvalidSequence { error_length: Some(error_length as u64) },
            None => InterfaceUtf8Failure::IncompleteSequence,
        },
    })?;

    if value.is_empty() {
        return Err(InterfaceValidationError::Malformed {
            context,
            cause: InterfaceMalformedCause::Missing { field },
        });
    }

    Ok(Arc::from(value))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use bray_diagnostics::DiagnosticInterfaceDeclarationRule as DeclarationRule;
    use bray_symbols::{ExternalSymbolKey, SymbolKind, SynthesizedOrdinalError, SynthesizedSymbolRole};

    use super::{KeyText, read_key, rule, write_string};
    use crate::tag::WireTag;
    use crate::{
        InterfaceMalformedCause, InterfaceValidationContext, InterfaceValidationError, InterfaceValidationField,
    };
    use bray_base::{WireEncoder, WireReader};

    /// Encodes a key of the given components.
    fn encode(components: &[fn(&mut WireEncoder)]) -> Vec<u8> {
        let mut encoder = WireEncoder::new();

        encoder.write_count(components.len());

        for write in components {
            write(&mut encoder);
        }

        encoder.into_bytes()
    }

    fn package(encoder: &mut WireEncoder) {
        encoder.write_number(1);
        write_string(encoder, "example.keys");
    }

    fn module(encoder: &mut WireEncoder) {
        encoder.write_number(2);
        encoder.write_number(1);
        write_string(encoder, "api");
    }

    fn decode(bytes: &[u8]) -> Result<ExternalSymbolKey, InterfaceValidationError> {
        read_key(&mut WireReader::new(bytes), KeyText::Inline)
    }

    /// Decodes a package, module and function key whose parts are spelled as given, once with the text inline and once
    /// with the text in a table.
    fn decode_function_key(
        package: &str,
        segment: &str,
        name: &str,
    ) -> Result<ExternalSymbolKey, InterfaceValidationError> {
        let strings: Vec<Arc<str>> = [package, "api", segment, name].into_iter().map(Arc::from).collect();

        let [inline, table] = [KeyText::Inline, KeyText::Table(&strings)].map(|text| {
            let mut encoder = WireEncoder::new();

            let write = |encoder: &mut WireEncoder, index: u32| match text {
                KeyText::Inline => write_string(encoder, &strings[index as usize]),
                KeyText::Table(_) => encoder.write_number(index),
            };

            encoder.write_number(3);

            encoder.write_number(1);
            write(&mut encoder, 0);

            encoder.write_number(2);
            encoder.write_number(2);
            write(&mut encoder, 1);
            write(&mut encoder, 2);

            encoder.write_number(3);
            encoder.write_number(SymbolKind::Function.to_wire());
            encoder.write_number(1);
            write(&mut encoder, 3);

            read_key(&mut WireReader::new(&encoder.into_bytes()), text)
        });

        assert_eq!(inline, table);

        inline
    }

    fn malformed(
        component: u64,
        cause: InterfaceMalformedCause,
    ) -> Result<ExternalSymbolKey, InterfaceValidationError> {
        Err(InterfaceValidationError::Malformed {
            context: InterfaceValidationContext::ExternalSymbolKey { component },
            cause,
        })
    }

    #[test]
    fn decoded_keys_reject_names_that_are_not_valid_names() {
        assert!(decode_function_key("example.keys", "shapes", "area").is_ok());

        for text in ["two words", "line\nbreak", "bell\u{7}", "tick`"] {
            assert_eq!(
                decode_function_key(&format!("example.{text}"), "shapes", "area"),
                malformed(
                    0,
                    InterfaceMalformedCause::InvalidValue { field: InterfaceValidationField::PackageName }
                ),
                "{text:?}"
            );

            assert_eq!(
                decode_function_key("example.keys", text, "area"),
                malformed(
                    1,
                    InterfaceMalformedCause::InvalidValueAt {
                        field: InterfaceValidationField::ModulePath,
                        index: 1
                    }
                ),
                "{text:?}"
            );

            assert_eq!(
                decode_function_key("example.keys", "shapes", text),
                malformed(
                    2,
                    InterfaceMalformedCause::InvalidValue { field: InterfaceValidationField::SymbolName }
                ),
                "{text:?}"
            );
        }
    }

    #[test]
    fn decoded_keys_reject_owners_that_do_not_fit() {
        let missing = |field| InterfaceMalformedCause::Missing { field };

        assert!(decode(&encode(&[package, module])).is_ok());
        assert_eq!(decode(&encode(&[])), malformed(0, missing(InterfaceValidationField::Identity)));

        assert_eq!(
            decode(&encode(&[module])),
            malformed(0, missing(InterfaceValidationField::Owner))
        );

        assert_eq!(
            decode(&encode(&[package, package])),
            malformed(1, rule(DeclarationRule::PackageKeyContainer))
        );

        assert_eq!(
            decode(&encode(&[package, module, module])),
            malformed(2, rule(DeclarationRule::ModuleOwnerNotPackage))
        );
    }

    #[test]
    fn decoded_keys_reject_identities_that_no_symbol_has() {
        let path_without_segments = |encoder: &mut WireEncoder| {
            encoder.write_number(2);
            encoder.write_number(0);
        };

        assert_eq!(
            decode(&encode(&[package, path_without_segments])),
            malformed(
                1,
                InterfaceMalformedCause::Missing { field: InterfaceValidationField::ModulePath }
            )
        );

        let local_binding = |encoder: &mut WireEncoder| {
            encoder.write_number(3);
            encoder.write_number(SymbolKind::LocalBinding.to_wire());
            encoder.write_number(1);
            write_string(encoder, "local");
        };

        assert_eq!(
            decode(&encode(&[package, module, local_binding])),
            malformed(2, rule(DeclarationRule::ExternalDeclarationKind))
        );

        let second_receiver = |encoder: &mut WireEncoder| {
            encoder.write_number(4);
            encoder.write_number(SynthesizedSymbolRole::ReceiverParameter.to_wire());
            encoder.write_number(1);
            encoder.write_number(1);
        };

        assert_eq!(
            decode(&encode(&[package, module, second_receiver])),
            malformed(2, SynthesizedOrdinalError::Forbidden.into())
        );
    }
}
