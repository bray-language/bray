use std::collections::{BTreeMap, BTreeSet};

use bray_symbols::{ExternalSymbolIdentity, SymbolKey, SymbolKeyData, SymbolKind, SymbolOrdinal};

use super::{InterfaceSymbolReference, PackageInterfaceIdentity, PackageInterfaceSurface};
use crate::InterfaceSectionTag;
use crate::external_key::{write_identity, write_key};
use crate::semantic::encode_value;
use crate::tag::WireTag;
use bray_base::WireEncoder;

pub(crate) struct EncodedSurfaceSection {
    pub(crate) tag: InterfaceSectionTag,
    pub(crate) record_count: u64,
    pub(crate) payload: Vec<u8>,
}

pub(crate) fn encode_surface(surface: &PackageInterfaceSurface) -> Vec<EncodedSurfaceSection> {
    let strings = StringEncoder::new(surface);

    vec![
        strings.encode_section(),
        encode_metadata(surface, &strings),
        encode_dependencies(surface, &strings),
        encode_symbols(surface, &strings),
        encode_overload_arms(surface),
        encode_re_exports(surface, &strings),
    ]
}

struct StringEncoder {
    values: Vec<String>,
    ids: BTreeMap<String, u32>,
}

impl StringEncoder {
    fn new(surface: &PackageInterfaceSurface) -> Self {
        let mut values = BTreeSet::new();

        collect_identity_strings(surface.identity(), &mut values);

        for dependency in surface.dependencies() {
            values.insert(dependency.package().as_str().to_owned());
            values.insert(dependency.product().as_str().to_owned());
        }

        for symbol in surface.symbols().symbols() {
            collect_identity_text(symbol.identity(), &mut values);
            values.extend(symbol.name().map(|name| name.as_str().to_owned()));
        }

        for edge in surface.re_exports() {
            values.insert(edge.name().as_str().to_owned());

            match edge.target() {
                InterfaceSymbolReference::Dependency { key, .. } => {
                    for key in key.ancestors() {
                        collect_identity_text(key.identity(), &mut values);
                    }
                }
                InterfaceSymbolReference::CompilerKnown(reference) => {
                    collect_compiler_known_key_strings(reference.key(), &mut values);
                }
                InterfaceSymbolReference::Local(_) => {}
            }
        }

        let values: Vec<_> = values.into_iter().collect();

        // Encoding owns this short-lived index. Cloned strings avoid self-referential storage.
        let ids = values
            .iter()
            .enumerate()
            .map(|(index, value)| (value.clone(), checked_u32(index)))
            .collect();

        Self { values, ids }
    }

    fn id(&self, value: &str) -> u32 {
        match self.ids.get(value) {
            Some(id) => *id,
            None => unreachable!("every encoded string must be collected before indexing"),
        }
    }

    fn encode_section(&self) -> EncodedSurfaceSection {
        let mut encoder = WireEncoder::new();

        for value in &self.values {
            encoder.write_count(value.len());
            encoder.write_bytes(value.as_bytes());
        }

        EncodedSurfaceSection {
            tag: InterfaceSectionTag::Strings,
            record_count: checked_u64(self.values.len()),
            payload: encoder.into_bytes(),
        }
    }
}

fn collect_identity_strings(identity: &PackageInterfaceIdentity, values: &mut BTreeSet<String>) {
    values.insert(identity.package().as_str().to_owned());
    values.insert(identity.version().to_string());
    values.insert(identity.product().as_str().to_owned());
    values.insert(identity.public_surface().as_str().to_owned());
}

fn collect_identity_text(identity: &ExternalSymbolIdentity, values: &mut BTreeSet<String>) {
    match identity {
        ExternalSymbolIdentity::Package(package) => {
            values.insert(package.as_str().to_owned());
        }
        ExternalSymbolIdentity::Module(path) => values.extend(path.segments().map(str::to_owned)),
        ExternalSymbolIdentity::Declaration { .. } | ExternalSymbolIdentity::Synthesized { .. } => {
            values.extend(identity.name().map(|name| name.as_str().to_owned()));
        }
    }
}

fn encode_metadata(surface: &PackageInterfaceSurface, strings: &StringEncoder) -> EncodedSurfaceSection {
    let identity = surface.identity();
    let mut encoder = WireEncoder::new();

    encoder.write_number(strings.id(identity.package().as_str()));
    encoder.write_number(strings.id(&identity.version().to_string()));
    encoder.write_number(strings.id(identity.product().as_str()));
    encoder.write_number(identity.kind().to_wire());
    encoder.write_number(strings.id(identity.public_surface().as_str()));

    encoded_section(InterfaceSectionTag::PackageMetadata, 1, encoder)
}

fn encode_dependencies(surface: &PackageInterfaceSurface, strings: &StringEncoder) -> EncodedSurfaceSection {
    let mut encoder = WireEncoder::new();

    for dependency in surface.dependencies() {
        encoder.write_number(strings.id(dependency.package().as_str()));
        encoder.write_number(strings.id(dependency.product().as_str()));
        encoder.write_bytes(dependency.content_hash().as_bytes());
    }

    encoded_section(
        InterfaceSectionTag::Dependencies,
        checked_u64(surface.dependencies().len()),
        encoder,
    )
}

fn encode_symbols(surface: &PackageInterfaceSurface, strings: &StringEncoder) -> EncodedSurfaceSection {
    let mut encoder = WireEncoder::new();

    for symbol in surface.symbols().symbols() {
        write_identity(&mut encoder, symbol.identity(), &mut |encoder, text| {
            encoder.write_number(strings.id(text));
        });

        encoder.write_number(symbol.visibility().to_wire());

        // Only the package has no container.
        if let Some(container) = symbol.container() {
            encoder.write_number(container.raw());
            encoder.write_number(symbol.place());
        }

        if symbol.kind() == SymbolKind::Module {
            encoder.write_number(u32::from(symbol.is_trusted()));
        }

        if symbol.kind().is_field() {
            encoder.write_number(u32::from(symbol.allows_mutation()));
        }

        if symbol.kind() == SymbolKind::UnionPayloadField {
            encode_value(&mut encoder, &symbol.position());
        }

        if has_parameter_name(symbol.identity()) {
            encoder.write_optional_number(symbol.name().map(|name| strings.id(name.as_str())));
        }
    }

    encoded_section(
        InterfaceSectionTag::SymbolIdentities,
        checked_u64(surface.symbols().symbols().len()),
        encoder,
    )
}

/// Whether the record of a symbol has a place for a name besides its identity.
pub(super) fn has_parameter_name(identity: &ExternalSymbolIdentity) -> bool {
    identity.kind().is_generic_parameter() && identity.name().is_none()
}

fn encode_overload_arms(surface: &PackageInterfaceSurface) -> EncodedSurfaceSection {
    let mut encoder = WireEncoder::new();

    for arm in surface.overload_arms().iter() {
        encoder.write_number(arm.overload().raw());
        encoder.write_number(arm.arm().raw());
    }

    encoded_section(
        InterfaceSectionTag::OverloadArms,
        checked_u64(surface.overload_arms().len()),
        encoder,
    )
}

fn encode_re_exports(surface: &PackageInterfaceSurface, strings: &StringEncoder) -> EncodedSurfaceSection {
    let mut encoder = WireEncoder::new();

    for edge in surface.re_exports() {
        encoder.write_number(edge.owner().raw());
        encoder.write_number(strings.id(edge.name().as_str()));
        encoder.write_number(edge.visibility().to_wire());

        match edge.target() {
            InterfaceSymbolReference::Local(symbol) => {
                encoder.write_number(1);
                encoder.write_number(symbol.raw());
            }
            InterfaceSymbolReference::Dependency { dependency, key } => {
                encoder.write_number(2);
                encoder.write_number(dependency.raw());
                write_key(&mut encoder, key, &mut |encoder, text| encoder.write_number(strings.id(text)));
            }
            InterfaceSymbolReference::CompilerKnown(reference) => {
                encoder.write_number(3);
                encode_compiler_known_key(&mut encoder, reference.key(), strings);
            }
        }
    }

    encoded_section(InterfaceSectionTag::ReExports, checked_u64(surface.re_exports().len()), encoder)
}

fn collect_compiler_known_key_strings(key: &SymbolKey, values: &mut BTreeSet<String>) {
    let mut current = key;

    loop {
        match current.data() {
            SymbolKeyData::CompilerKnownDeclaration { key, .. } => {
                values.insert(key.as_str().to_owned());

                return;
            }
            SymbolKeyData::Synthesized(key) => current = key.subject(),
            _ => unreachable!("validated compiler-known references have catalog roots"),
        }
    }
}

fn encode_compiler_known_key(encoder: &mut WireEncoder, key: &SymbolKey, strings: &StringEncoder) {
    let mut components = Vec::new();
    let mut current = key;

    loop {
        components.push(current);

        match current.data() {
            SymbolKeyData::Synthesized(key) => current = key.subject(),
            SymbolKeyData::CompilerKnownDeclaration { .. } => break,
            _ => unreachable!("validated compiler-known references have catalog roots"),
        }
    }

    components.reverse();
    encoder.write_count(components.len());

    for component in components {
        match component.data() {
            SymbolKeyData::CompilerKnownDeclaration { key, kind } => {
                encoder.write_number(1);
                encoder.write_number(strings.id(key.as_str()));
                encoder.write_number(kind.to_wire());
            }
            SymbolKeyData::Synthesized(key) => {
                encoder.write_number(2);
                encoder.write_number(key.role().to_wire());
                encoder.write_optional_number(key.ordinal().map(SymbolOrdinal::raw));
            }
            _ => unreachable!("validated compiler-known references contain known components"),
        }
    }
}

fn encoded_section(tag: InterfaceSectionTag, record_count: u64, encoder: WireEncoder) -> EncodedSurfaceSection {
    EncodedSurfaceSection { tag, record_count, payload: encoder.into_bytes() }
}

fn checked_u32(value: usize) -> u32 {
    match u32::try_from(value) {
        Ok(value) => value,
        Err(_) => unreachable!("validated interface collection must fit in u32"),
    }
}

fn checked_u64(value: usize) -> u64 {
    match u64::try_from(value) {
        Ok(value) => value,
        Err(_) => unreachable!("interface collection length must fit in u64"),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use bray_symbols::{
        ExternalSymbolKey, ImportedOverloadArm, ImportedSymbolIdentityInput, InterfaceSymbolId, MemberVisibility,
        ModulePathKey, PackageIdentity, SymbolKind, SymbolName, SymbolOrdinal,
    };

    use super::{EncodedSurfaceSection, encode_surface};
    use crate::surface::decoding::{IdentitySections, decode_sections};
    use crate::test_support::{UNKNOWN_TAG, package_version};
    use crate::{
        DependencyInterfaceId, InterfaceContentHash, InterfaceDependency, InterfaceProductIdentity,
        InterfaceProductKind, InterfaceReExport, InterfaceSectionTag, InterfaceSymbolReference,
        InterfaceValidationError, PackageInterfaceIdentity, PackageInterfaceSurface, ValidatedInterfaceSection,
    };

    #[test]
    fn identity_sections_round_trip_every_eager_surface_category() {
        let surface = surface(false);
        let sections = encode_surface(&surface);
        let decoded = decode(&sections);

        assert_eq!(decoded, Ok(surface.clone()));
    }

    #[test]
    fn unknown_declaration_and_lookup_visibility_tags_are_rejected() {
        for (tag, position) in [
            (InterfaceSectionTag::SymbolIdentities, 2),
            (InterfaceSectionTag::ReExports, 2),
        ] {
            let mut sections = encode_surface(&surface(false));

            let section = sections
                .iter_mut()
                .find(|section| section.tag == tag)
                .expect("fixture lookup must find its expected value");

            section.payload[position] = UNKNOWN_TAG;

            assert!(matches!(
                decode(&sections),
                Err(InterfaceValidationError::Malformed {
                    cause: crate::InterfaceMalformedCause::InvalidDiscriminant {
                        field: crate::InterfaceValidationField::Visibility,
                        actual,
                    },
                    ..
                }) if actual == u64::from(UNKNOWN_TAG)
            ));
        }
    }

    #[test]
    fn canonical_encoding_is_stable_for_reordered_collections() {
        let first = encode_surface(&surface(false));
        let second = encode_surface(&surface(true));

        assert_eq!(section_bytes(&first), section_bytes(&second));
    }

    #[test]
    fn malformed_export_references_are_rejected() {
        let mut sections = encode_surface(&surface(false));

        let Some(re_exports) = sections
            .iter_mut()
            .find(|section| section.tag == InterfaceSectionTag::ReExports)
        else {
            panic!("export section must be encoded");
        };

        re_exports.payload[4] = UNKNOWN_TAG;

        assert!(matches!(
            decode(&sections),
            Err(InterfaceValidationError::SurfaceBuild { cause })
                if matches!(
                    cause.as_ref(),
                    crate::PackageInterfaceSurfaceBuildError::ExportTargetOutOfBounds(target)
                        if *target == InterfaceSymbolId::new(u32::from(UNKNOWN_TAG))
                )
        ));
    }

    #[test]
    fn only_overload_families_have_arms() {
        use crate::PackageInterfaceSurfaceBuildError as Error;

        let missing = InterfaceSymbolId::new(99);

        let build = |overload, arm| {
            let surface = surface(false);

            PackageInterfaceSurface::try_new(
                surface.identity().clone(),
                [],
                symbols(),
                [ImportedOverloadArm::new(overload, arm)],
                [],
            )
            .err()
        };

        let overload = symbol(SymbolKind::CallableOverload);
        let function = symbol(SymbolKind::Function);

        assert_eq!(build(overload, function), None);
        assert_eq!(build(function, overload), Some(Error::InvalidOverload(function)));
        assert_eq!(build(overload, missing), Some(Error::OverloadArmOutOfBounds(missing)));
        assert_eq!(build(missing, function), Some(Error::OverloadArmOutOfBounds(missing)));
    }

    /// Returns a module with a generic struct that has a field, a function and an overload family.
    fn symbols() -> Vec<ImportedSymbolIdentityInput> {
        let package = ExternalSymbolKey::package(package_identity("example.package"));
        let module = module_key(package.clone(), "api");

        let named = |owner: &ExternalSymbolKey, kind, name| {
            ExternalSymbolKey::named(owner.clone(), kind, symbol_name(name))
                .unwrap_or_else(|| panic!("a {:?} must name a {kind:?}", owner.kind()))
        };

        let structure = named(&module, SymbolKind::Struct, "Widget");

        let parameter =
            ExternalSymbolKey::ordinal(structure.clone(), SymbolKind::GenericTypeParameter, SymbolOrdinal::new(0))
                .expect("a struct must take a type");

        let mut keys = [
            parameter,
            named(&structure, SymbolKind::StructField, "value"),
            structure,
            named(&module, SymbolKind::Function, "run"),
            named(&module, SymbolKind::CallableOverload, "start"),
            module,
            package,
        ];

        keys.sort();

        let mut places = BTreeMap::new();

        keys.iter()
            .map(|key| {
                let container = key.owner().and_then(|owner| keys.iter().position(|key| key == owner));
                let next = places.entry(container).or_insert(0);
                let place = *next;

                *next += 1;

                let symbol = ImportedSymbolIdentityInput::new(
                    key.identity().clone(),
                    container.map(|index| InterfaceSymbolId::new(index as u32)),
                    place,
                    MemberVisibility::Public,
                );

                if key.kind().is_field() {
                    symbol.with_mutation()
                } else if key.kind().is_generic_parameter() {
                    symbol.with_parameter_name(symbol_name("T"))
                } else if key.kind() == SymbolKind::Module {
                    symbol.with_trust()
                } else {
                    symbol
                }
            })
            .collect()
    }

    fn symbol(kind: SymbolKind) -> InterfaceSymbolId {
        let index = symbols()
            .iter()
            .position(|symbol| symbol.kind() == kind)
            .unwrap_or_else(|| panic!("the test symbols must contain a {kind:?}"));

        InterfaceSymbolId::new(index as u32)
    }

    fn surface(reverse: bool) -> PackageInterfaceSurface {
        let package = package_identity("example.package");
        let product = product_identity("library");

        let Some(identity) = PackageInterfaceIdentity::try_new(
            package,
            package_version(),
            product,
            InterfaceProductKind::Library,
            "surface-v1",
        ) else {
            panic!("test interface identity must be valid");
        };

        let mut dependencies = dependencies();

        let overload_arms = [ImportedOverloadArm::new(
            symbol(SymbolKind::CallableOverload),
            symbol(SymbolKind::Function),
        )];

        let dependency_key = dependency_function_key();
        let dependency = DependencyInterfaceId::new(u32::from(reverse));

        let mut re_exports = vec![
            InterfaceReExport::new(
                InterfaceSymbolId::new(1),
                symbol_name("dep_run"),
                InterfaceSymbolReference::Dependency { dependency, key: dependency_key },
                bray_symbols::MemberVisibility::Internal,
            ),
            InterfaceReExport::new(
                InterfaceSymbolId::new(1),
                symbol_name("Gadget"),
                InterfaceSymbolReference::Local(InterfaceSymbolId::new(2)),
                bray_symbols::MemberVisibility::Public,
            ),
        ];

        if reverse {
            dependencies.reverse();
            re_exports.reverse();
        }

        match PackageInterfaceSurface::try_new(identity, dependencies, symbols(), overload_arms, re_exports) {
            Ok(surface) => surface,
            Err(error) => panic!("test surface must be valid: {error:?}"),
        }
    }

    fn dependencies() -> Vec<InterfaceDependency> {
        vec![
            InterfaceDependency::new(
                package_identity("dep.package"),
                product_identity("dep-library"),
                InterfaceContentHash::from_bytes([1; 32]),
            ),
            InterfaceDependency::new(
                package_identity("z.package"),
                product_identity("z-library"),
                InterfaceContentHash::from_bytes([2; 32]),
            ),
        ]
    }

    fn dependency_function_key() -> ExternalSymbolKey {
        let package = ExternalSymbolKey::package(package_identity("dep.package"));
        let module = module_key(package, "api");

        match ExternalSymbolKey::named(module, SymbolKind::Function, symbol_name("run")) {
            Some(key) => key,
            None => panic!("dependency function key must be valid"),
        }
    }

    fn module_key(package: ExternalSymbolKey, segment: &str) -> ExternalSymbolKey {
        let Ok(path) = ModulePathKey::try_new([segment]) else {
            panic!("module path must be valid");
        };

        match ExternalSymbolKey::module(package, path) {
            Some(key) => key,
            None => panic!("module key must be valid"),
        }
    }

    fn package_identity(value: &str) -> PackageIdentity {
        match PackageIdentity::try_new(value) {
            Some(identity) => identity,
            None => panic!("package identity must be valid"),
        }
    }

    fn product_identity(value: &str) -> InterfaceProductIdentity {
        match InterfaceProductIdentity::try_new(value) {
            Some(identity) => identity,
            None => panic!("product identity must be valid"),
        }
    }

    fn symbol_name(value: &str) -> SymbolName {
        match SymbolName::try_new(value) {
            Some(name) => name,
            None => panic!("symbol name must be valid"),
        }
    }

    fn decode(sections: &[EncodedSurfaceSection]) -> Result<PackageInterfaceSurface, InterfaceValidationError> {
        let view = |tag| {
            let Some(section) = sections.iter().find(|section| section.tag == tag) else {
                panic!("required test section must exist: {tag:?}");
            };

            ValidatedInterfaceSection::for_test(section.tag, section.record_count, &section.payload)
        };

        decode_sections(IdentitySections {
            strings: view(InterfaceSectionTag::Strings),
            metadata: view(InterfaceSectionTag::PackageMetadata),
            dependencies: view(InterfaceSectionTag::Dependencies),
            symbols: view(InterfaceSectionTag::SymbolIdentities),
            overload_arms: view(InterfaceSectionTag::OverloadArms),
            re_exports: view(InterfaceSectionTag::ReExports),
        })
    }

    fn section_bytes(sections: &[EncodedSurfaceSection]) -> Vec<(InterfaceSectionTag, Vec<u8>)> {
        sections.iter().map(|section| (section.tag, section.payload.clone())).collect()
    }
}
