use std::collections::BTreeMap;
use std::sync::Arc;

use bray_base::NonEmptySharedStr;
use bray_codegen::{BackendArtifactKind, CodegenSpecialization, CodegenSymbolKey, CodegenUnitKey};
use bray_emitter::{ArtifactKind, EmissionPlan, LinkStaging, LinkStagingError, ProductLinkInputs, StagedArtifact};
use bray_linker::{LinkInputMode, LinkInputProvenance, LinkInputSource, LinkInputSpec};
use bray_native_artifact::{
    NativeArtifactIndex, NativeContentDigest, NativeIndexError, NativeUnit, NativeUnitKind, NativeUnitSummary,
};
use bray_package_interface::{
    InterfaceArtifact, InterfaceNativeBinding, InterfaceValidationLimits, PackageImplementationArtifact,
    PackageInterfaceExportBundle,
};
use bray_symbols::SymbolKeyData;
use bray_target::{NativeTarget, ObjectFormat};

use super::diagnostics::ProductEmissionErrorKind;
use crate::compilation::product::published_specialization_key;
use crate::compilation::{Compilation, NativeProductPlan};
use crate::fact::CancellationToken;

/// Stages the selected package and runtime units and adds them to the product's link inputs.
pub(super) fn stage_native_link_inputs(
    plan: &EmissionPlan,
    native: &NativeProductPlan,
    inputs: ProductLinkInputs,
    staging: &LinkStaging,
    cancellation: &CancellationToken,
) -> Result<ProductLinkInputs, ProductEmissionErrorKind> {
    let target = NativeTarget::for_identity(native.target().identity())
        .expect("selected native product target must be supported");

    // A static library keeps its objects as members, and Apple's linkers reject an archive without a symbol table.
    let packs_objects =
        target.object_format() != ObjectFormat::MachO && plan.request().artifact(ArtifactKind::StaticLibrary).is_none();

    let mut seen = std::collections::BTreeSet::new();

    let selected = native
        .selected_native_units()
        .iter()
        .filter(|unit| seen.insert((&unit.package, unit.digest)))
        .collect::<Vec<_>>();

    let (packed, separate) = selected
        .iter()
        .copied()
        .partition::<Vec<_>, _>(|unit| packs_objects && unit.kind == NativeUnitKind::Object);

    let mut native_inputs = Vec::new();

    for (ordinal, unit) in separate.into_iter().enumerate() {
        let path = staging
            .stage_imported_native_unit(ordinal, unit.kind.into(), target, &unit.bytes, cancellation)
            .map_err(product_staging_error)?;

        let input = LinkInputSpec::try_new(
            unit.kind.into(),
            LinkInputSource::file(path),
            LinkInputProvenance::Package(unit.package.clone()),
            LinkInputMode::Ordinary,
        )
        .map_err(|error| {
            ProductEmissionErrorKind::LinkPlan(bray_emitter::LinkPlanConstructionError::InvalidInput(error))
        })?;

        native_inputs.push(input);
    }

    let mut packages = BTreeMap::<_, Vec<_>>::new();

    for unit in packed {
        packages
            .entry(&unit.package)
            .or_default()
            .push((unit.digest, unit.bytes.as_ref()));
    }

    for (ordinal, (package, objects)) in packages.into_iter().enumerate() {
        let archive = staging
            .stage_object_archive(
                &format!("{}-{ordinal}", LinkStaging::PACKAGE_OBJECT_ARCHIVE),
                target,
                objects,
                cancellation,
            )
            .map_err(product_staging_error)?;

        native_inputs.push(LinkInputSpec::whole_archive(
            archive,
            LinkInputProvenance::Package(package.clone()),
        ));
    }

    native_inputs.extend(selected.iter().flat_map(|unit| unit.native_links.iter().cloned()));

    let runtime_objects = inputs
        .runtime()
        .into_iter()
        .filter(|_| packs_objects)
        .flat_map(|runtime| runtime.native_units())
        .filter(|unit| unit.kind() == NativeUnitKind::Object)
        .map(|unit| {
            let bytes = unit.payload().contents().expect("authentication must keep object bytes");

            (unit.digest(), bytes.as_ref())
        })
        .collect::<Vec<_>>();

    if runtime_objects.is_empty() {
        return Ok(inputs.with_additional_native_inputs(native_inputs));
    }

    let archive = staging
        .stage_object_archive(LinkStaging::RUNTIME_OBJECT_ARCHIVE, target, runtime_objects, cancellation)
        .map_err(product_staging_error)?;

    Ok(inputs
        .with_additional_native_inputs(native_inputs)
        .with_runtime_object_archive(archive))
}

pub(super) fn product_staging_error(error: LinkStagingError) -> ProductEmissionErrorKind {
    if error == LinkStagingError::Cancelled {
        ProductEmissionErrorKind::Cancelled
    } else {
        ProductEmissionErrorKind::Staging(error)
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "native packaging joins emission and staging plans, contributions, interface bundle, and optional linking"
)]
pub(super) fn package_native_implementation(
    compilation: &Compilation,
    plan: &EmissionPlan,
    staging: Option<&LinkStaging>,
    native: &NativeProductPlan,
    contributions: Option<&bray_emitter::BackendContributionSet>,
    interface: &InterfaceArtifact,
    bundle: &PackageInterfaceExportBundle,
    linking: Option<(&bray_linker::Linker, &bray_emitter::ProductLinkInputs)>,
    cancellation: &CancellationToken,
) -> Result<PackageImplementationArtifact, ProductEmissionErrorKind> {
    let target = NativeTarget::ALL
        .into_iter()
        .find(|target| target.as_str() == native.target().profile().identity().as_str())
        .expect("native product target must be one of the toolchain's supported targets");

    let mut units = Vec::new();
    let mut members = Vec::new();
    let mut opaque_keys = Vec::new();
    let mut payloads = Vec::new();
    let mut unit_digests = BTreeMap::new();

    let contributions: BTreeMap<_, _> = contributions
        .into_iter()
        .flat_map(bray_emitter::BackendContributionSet::contributions)
        .map(|contribution| (contribution.id(), contribution))
        .collect();

    let mut mappings_by_unit = BTreeMap::new();

    for mapping in native.mappings() {
        mappings_by_unit.entry(mapping.unit()).or_insert(mapping);
    }

    for staged in staging.into_iter().flat_map(LinkStaging::inputs) {
        let result = native_contribution_unit(plan, staged, contributions[staged.artifact()], native.native_links())?;

        let Some((key, unit, bytes)) = result else {
            continue;
        };

        let mapping = mappings_by_unit.get(&key).expect("staged native unit must have mappings");

        let unit = unit.with_statics(
            native
                .native_statics()
                .iter()
                .filter(|entry| {
                    mapping
                        .static_storages()
                        .iter()
                        .any(|storage| storage.defines_storage() && storage.host_name() == entry.symbol())
                })
                .cloned(),
        );

        let digest = unit.digest();

        members.push(staged.clone());

        if matches!(unit.summary(), NativeUnitSummary::Opaque { .. }) {
            opaque_keys.push(key);
        } else {
            units.push(unit);
            payloads.push((digest.bytes(), bytes));
            unit_digests.insert(key, digest);
        }
    }

    // An opaque member can refer to any member in its producer. Preserve a lazy archive
    // of the complete representation so the native linker can finish that unknown closure.
    if !opaque_keys.is_empty() {
        let (unit, bytes) =
            package_opaque_archive(compilation, plan, staging, &members, linking, cancellation, &contributions)?;

        let unit = unit.with_statics(native.native_statics().iter().cloned());

        unit_digests.extend(opaque_keys.into_iter().map(|key| (key, unit.digest())));
        payloads.push((unit.digest().bytes(), bytes));
        units.push(unit);
    }

    let producer = crate::compilation::product::native_producer_identity(
        native.backend().identity(),
        native.options(),
        bundle.implementation_configuration(),
        target,
    );

    let index = NativeArtifactIndex::try_new(target, producer, units, [])
        .expect("compiler-produced native unit set must form a valid index");

    let index_bytes = match index.encode() {
        Ok(bytes) => bytes,
        Err(NativeIndexError::SizeLimitExceeded) => {
            return Err(ProductEmissionErrorKind::NativeIndexSizeLimitExceeded);
        }
        Err(error) => panic!("compiler-produced native index must encode: {error:?}"),
    };

    let bindings = native_bindings(compilation, native, bundle, target, &index, &unit_digests)?;

    let artifact = PackageImplementationArtifact::try_from_export_bundle_with_native(
        interface,
        bundle,
        &index_bytes,
        &payloads,
        &bindings,
        InterfaceValidationLimits::default(),
    )
    .map_err(ProductEmissionErrorKind::from)?;

    artifact
        .native_artifact()
        .expect("compiler-produced native package must authenticate before publication");

    Ok(artifact)
}

fn package_opaque_archive(
    compilation: &Compilation,
    plan: &EmissionPlan,
    staging: Option<&LinkStaging>,
    members: &[StagedArtifact],
    linking: Option<(&bray_linker::Linker, &bray_emitter::ProductLinkInputs)>,
    cancellation: &CancellationToken,
    contributions: &BTreeMap<&bray_emitter::ArtifactId, &bray_emitter::ArtifactContribution>,
) -> Result<(NativeUnit, Arc<[u8]>), ProductEmissionErrorKind> {
    let (linker, inputs) = linking.ok_or(ProductEmissionErrorKind::MissingLinker)?;

    let staging = staging.expect("an opaque member must be staged");

    let archive = bray_emitter::construct_package_archive_plan(plan, staging, members, inputs, linker)
        .map_err(ProductEmissionErrorKind::LinkPlan)?;

    let outcome = compilation
        .link_product_with_cancellation(linker, &archive, cancellation)
        .map_err(ProductEmissionErrorKind::Query)?;

    match outcome.status() {
        bray_linker::LinkStatus::Complete(_) => {}
        bray_linker::LinkStatus::Cancelled => return Err(ProductEmissionErrorKind::Cancelled),
        bray_linker::LinkStatus::Failed(_) => return Err(ProductEmissionErrorKind::Link(outcome.into_diagnostics())),
    }

    let path = archive.outputs()[0].destination().path();

    let bytes = std::fs::read(path)
        .map_err(|error| ProductEmissionErrorKind::NativeRead { path: path.to_path_buf(), kind: error.kind() })?;

    let digest = NativeContentDigest::new(
        bray_base::sha256_reader(bytes.as_slice()).expect("hashing archive memory cannot fail"),
    );

    let member_units = members
        .iter()
        .map(|member| {
            contributions[member.artifact()]
                .native_unit()
                .expect("compiler-produced archive member must have native obligations")
        })
        .collect::<Vec<_>>();

    let summary = NativeUnitSummary::opaque_archive(
        member_units.iter().flat_map(|unit| unit.summary().defined_symbols()).cloned(),
        member_units.iter().flat_map(|unit| unit.summary().references()).cloned(),
    );

    Ok((
        NativeUnit::new(
            digest,
            NativeUnitKind::OpaqueArchive,
            summary,
            member_units.iter().flat_map(|unit| unit.native_links().iter().cloned()),
        ),
        Arc::from(bytes),
    ))
}

fn exact_native_binding_symbol(
    definitions: &[bray_native_artifact::NativeDefinition],
    object_name: &str,
) -> Option<NonEmptySharedStr> {
    // A unit orders its definitions by name.
    let position = definitions.partition_point(|definition| definition.symbol().name().as_str() < object_name);
    let name = definitions.get(position)?.symbol().name();

    (name.as_str() == object_name).then(|| name.clone())
}

fn native_bindings(
    compilation: &Compilation,
    native: &NativeProductPlan,
    bundle: &PackageInterfaceExportBundle,
    target: NativeTarget,
    index: &NativeArtifactIndex,
    unit_digests: &BTreeMap<CodegenUnitKey, NativeContentDigest>,
) -> Result<Vec<InterfaceNativeBinding>, ProductEmissionErrorKind> {
    let graph = compilation.symbol_graph().map_err(ProductEmissionErrorKind::Query)?;

    let mut bindings = Vec::new();

    for mappings in native.mappings() {
        let Some(&digest) = unit_digests.get(mappings.unit()) else {
            continue;
        };

        let unit_position = index
            .units()
            .binary_search_by_key(&digest, NativeUnit::digest)
            .expect("indexed unit must be present for every native mapping");

        let unit = &index.units()[unit_position];

        for mapping in mappings.symbols() {
            if !mapping.defines_in(mappings.unit()) {
                continue;
            }

            let CodegenSymbolKey::Instance(instance) = mapping.key() else {
                continue;
            };

            // Other products compile the remaining instances themselves, because their code then fits their callers.
            if instance.specialization() != &CodegenSpecialization::NonGeneric
                && !native.generic_roots().contains(instance)
            {
                continue;
            }

            let bray_ir::MirUnitKey::Bound(bound) = instance.template() else {
                continue;
            };

            // Nested callables have native symbols but no independent interface declaration.
            // Binding them to their lexical owner would replace that declaration's implementation.
            if bound.kind() != bray_bound_tree::BoundUnitKind::CallableBody {
                continue;
            }

            let external = match bound.declared_owner().data() {
                SymbolKeyData::External(external) => {
                    // The binding key owns the external identity after this graph borrow ends.
                    external.clone()
                }
                SymbolKeyData::SourceDeclaration { .. } | SymbolKeyData::Synthesized(_) => {
                    let symbol = graph
                        .symbol_for_key(bound.declared_owner())
                        .expect("emitted source declaration must belong to the loaded symbol graph");

                    crate::compilation::export::external_symbol_key(graph, compilation.package_identity(), symbol)
                        .map_err(ProductEmissionErrorKind::PackageInterface)?
                }
                _ => continue,
            };

            let Some(owner) = bundle.surface().symbols().symbol_by_external_key(&external) else {
                continue;
            };

            let object_name = target.object_symbol_name(mapping.name().as_str());

            let symbol = match unit.summary() {
                NativeUnitSummary::Exact { definitions, .. } => {
                    exact_native_binding_symbol(definitions, object_name.as_ref())
                }
                NativeUnitSummary::Opaque { .. } | NativeUnitSummary::LazyArchive { .. } => {
                    NonEmptySharedStr::try_new(object_name.as_ref())
                }
            };

            let Some(symbol) = symbol else {
                continue;
            };

            let Some(key) = published_specialization_key(
                instance,
                &external,
                bundle.implementation_configuration(),
                bundle.surface().dependencies(),
            ) else {
                continue;
            };

            bindings.push(
                InterfaceNativeBinding::new(owner, key, *native.options(), digest.bytes(), symbol)
                    .with_lane_requirements(native.native_lane_requirements(instance).iter().copied()),
            );
        }
    }

    Ok(bindings)
}

type NativeContributionUnit = (CodegenUnitKey, NativeUnit, Arc<[u8]>);

fn native_contribution_unit(
    plan: &EmissionPlan,
    staged: &StagedArtifact,
    contribution: &bray_emitter::ArtifactContribution,
    native_links: &[bray_symbols::NativeLinkRequirement],
) -> Result<Option<NativeContributionUnit>, ProductEmissionErrorKind> {
    let planned = plan
        .artifact(staged.artifact())
        .expect("staged native input must belong to the immutable emission plan");

    let Some(artifact) = planned.producer().backend_artifact() else {
        return Ok(None);
    };

    if artifact.kind() != BackendArtifactKind::RelocatableObject {
        return Ok(None);
    }

    let unit = contribution
        .native_unit()
        .expect("compiler-produced native contribution must carry final-byte obligations");

    let bytes = contribution.content().shared_bytes();

    // The index retains shared summary arrays after the contribution set is released.
    let unit = NativeUnit::new(
        unit.digest(),
        unit.kind(),
        unit.summary().clone(),
        unit.native_links().iter().chain(native_links).cloned(),
    );

    Ok(Some((artifact.unit().clone(), unit, bytes)))
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};
    use std::sync::Arc;

    use bray_base::NonEmptySharedStr;
    use bray_codegen::{CodeGenerator, CodegenInstanceKey, CodegenSymbolKey};
    use bray_ir::MirUnitKey;
    use bray_native_artifact::{
        NativeContentDigest, NativeDefinition, NativeDefinitionSelection, NativeUnit, NativeUnitKind, NativeUnitSummary,
    };
    use bray_package_interface::{
        InterfaceLanguageRevision, InterfaceProductIdentity, InterfaceProductKind, InterfaceValidationLimits,
        InterfaceValidationPolicy, PackageImplementationArtifact, PackageInterfaceIdentity, encode_package_interface,
    };
    use bray_symbols::{
        NativeSymbolBinding, NativeSymbolContract, NativeSymbolPresence, PackageIdentity, ProductIdentity, ProductKind,
    };

    use super::exact_native_binding_symbol;

    /// A library that calls its own generic code, with a function that only generic code calls.
    const MEASURES: &str = r#"
        module measures;

        trait Measured
        {
            func measure() -> i32;

            func measure_twice() -> i32
            {
                return self.measure() + self.measure();
            }
        }

        struct Point
        {
            x: i32;
            y: i32;
        }

        impl PointMeasured = Point(Measured)
        {
            func measure() -> i32
            {
                return self.x + self.y;
            }
        }

        func checked<Value>(pos value: &Value) -> i32
            with(Value: Measured)
        {
            return checked_measure(value);
        }

        internal func checked_measure<Value>(pos value: &Value) -> i32
            with(Value: Measured)
        {
            return at_least_zero(value.measure());
        }

        internal func at_least_zero(pos value: i32) -> i32
        {
            return if value < 0 { yield 0; } else { yield value; };
        }

        func twice_the_first_point() -> i32
        {
            let point: Point = Point { x = 1, y = 2 };

            return point.measure_twice();
        }
    "#;

    #[test]
    fn anonymous_native_symbols_do_not_bind_the_enclosing_declaration() {
        let library = publish(
            "example.library",
            r#"
                module library;

                func exported() -> i32
                {
                    let first = lambda() -> i32 { return 1; };
                    let second = lambda(pos value: i32) -> i32 { return value; };

                    return second(first());
                }
            "#,
        );

        assert!(
            library.definitions >= 3,
            "the native plan must retain both local callable definitions"
        );

        assert_eq!(library.bindings, 1, "only the declared exported function has a package binding");
    }

    #[test]
    fn products_link_the_methods_that_a_library_generates() {
        let library = publish("example.library", MEASURES);

        for method in ["measure", "measure_twice"] {
            let source = format!(
                r#"
                    module application;

                    using example.library.measures;
                    using example.library.measures.PointMeasured;

                    func use_measures()
                    {{
                        let value = example.library.measures.Point {{ x = 1, y = 2 }};

                        _ = value.{method}();
                    }}
                "#
            );

            assert_eq!(linked_and_generated(&library, &source), (1, 0), "{method}");
        }
    }

    #[test]
    fn products_link_only_the_generic_instances_that_a_library_keeps() {
        let library = publish(
            "std",
            r#"
                module std.io;

                func first<Value>(pos value: (Value, Value)) -> Value
                    with(disposable<Value>())
                {
                    let (kept, _) = value;

                    return kept;
                }

                func first_number() -> u64
                {
                    return first<u64>((1, 2));
                }

                internal func print_common_types()
                {
                    _ = first<i32>((1, 2));
                }
            "#,
        );

        for (ty, expected) in [("i32", (1, 0)), ("u64", (0, 1))] {
            let source = format!(
                r#"
                    module application;

                    using std.io;

                    func use_first() -> {ty}
                    {{
                        return std.io.first<{ty}>((1, 2));
                    }}
                "#
            );

            assert_eq!(linked_and_generated(&library, &source), expected, "{ty}");
        }
    }

    #[test]
    fn products_link_the_internal_functions_that_generic_code_calls() {
        let source = r#"
            module application;

            using example.library.measures;

            struct Length
            {
                meters: i32;
            }

            impl LengthMeasured = Length(example.library.measures.Measured)
            {
                func measure() -> i32
                {
                    return self.meters;
                }
            }

            func use_measures()
            {
                let length: Length = Length { meters = 5 };

                _ = example.library.measures.checked<Length>(&length);
            }
        "#;

        assert_eq!(linked_and_generated(&publish("example.library", MEASURES), source), (1, 2));
    }

    #[test]
    fn libraries_generate_nothing_for_generic_code_that_products_cannot_reach() {
        let library = publish(
            "example.library",
            r#"
                module library;

                internal func first<Value>(pos value: (Value, Value)) -> Value
                    with(disposable<Value>())
                {
                    let (kept, _) = value;

                    end_first();

                    return kept;
                }

                internal func end_first() {}
            "#,
        );

        assert_eq!(library.definitions, 0);
    }

    struct PublishedLibrary {
        definitions: usize,
        bindings: usize,
        dependency: crate::DependencyInterfaceInput,
    }

    /// Publishes a library whose native units hold stand-ins for the machine code.
    fn publish(package: &str, source: &str) -> PublishedLibrary {
        let package = PackageIdentity::try_new(package).expect("fixture package identity must be valid");

        let product =
            InterfaceProductIdentity::try_new("library").expect("fixture interface product identity must be valid");

        let identity = PackageInterfaceIdentity::try_new(
            package.clone(),
            crate::test_support::package_version(),
            product.clone(),
            InterfaceProductKind::Library,
            "public",
        )
        .expect("fixture package interface identity must be valid");

        let request = compilation_request(package.clone(), source, ProductKind::Library).with_package_interface_export(
            crate::PackageInterfaceExportRequest::new(identity, InterfaceLanguageRevision::new(0)),
        );

        let request = match package.as_str() {
            "std" => request.with_standard_library_source_authority(),
            _ => request,
        };

        let (compilation, native) = planned(request, ProductIdentity::try_new(package.clone(), "library"));

        let bundle = compilation
            .package_interface_export_bundle()
            .expect("fixture `package_interface_export_bundle` call must succeed")
            .as_ref()
            .expect("fixture optional value must be present");

        let target = bray_target::NativeTarget::for_identity(native.target().identity())
            .expect("fixture `bray_target::NativeTarget::for_identity` call must succeed");

        let mut digests = BTreeMap::new();
        let mut units = Vec::new();
        let mut payloads = Vec::new();
        let mut symbols = 0;

        for (ordinal, mappings) in native.mappings().iter().enumerate() {
            let bytes: Arc<[u8]> = Arc::from(format!("object {ordinal}").into_bytes());

            let digest = NativeContentDigest::new(
                bray_base::sha256_reader(bytes.as_ref()).expect("hashing bytes in memory cannot fail"),
            );

            digests.insert(mappings.unit().clone(), digest);
            payloads.push((digest.bytes(), bytes));

            let definitions = mappings
                .symbols()
                .iter()
                .filter(|mapping| mapping.defines_in(mappings.unit()))
                .map(|mapping| {
                    symbols += 1;

                    definition(
                        target.object_symbol_name(mapping.name().as_str()).as_ref(),
                        None,
                        NativeDefinitionSelection::Ordinary,
                    )
                })
                .collect();

            units.push(NativeUnit::new(
                digest,
                NativeUnitKind::Object,
                NativeUnitSummary::Exact {
                    definitions,
                    references: [].into(),
                    roots: [].into(),
                },
                [],
            ));
        }

        let producer = crate::compilation::product::native_producer_identity(
            native.backend().identity(),
            native.options(),
            bundle.implementation_configuration(),
            target,
        );

        let index = bray_native_artifact::NativeArtifactIndex::try_new(target, producer, units, [])
            .expect("fixture native artifact index must be valid");

        let bindings = super::native_bindings(&compilation, &native, bundle, target, &index, &digests)
            .expect("fixture `super::native_bindings` call must succeed");

        let interface = encode_package_interface(bundle).expect("fixture interface must encode");

        let implementation = PackageImplementationArtifact::try_from_export_bundle_with_native(
            &interface,
            bundle,
            &index.encode().expect("fixture native artifact index must encode"),
            &payloads,
            &bindings,
            InterfaceValidationLimits::default(),
        )
        .expect("fixture implementation must be valid");

        PublishedLibrary {
            definitions: symbols,
            bindings: bindings.len(),
            dependency: crate::DependencyInterfaceInput::new(
                package,
                product,
                "library.brayi",
                interface.shared_bytes(),
                InterfaceValidationPolicy::new(InterfaceLanguageRevision::new(0)),
            )
            .with_implementation_artifact("library.brayimpl", Arc::new(implementation)),
        }
    }

    /// Returns how many functions of the library another one links and how many it generates.
    fn linked_and_generated(library: &PublishedLibrary, source: &str) -> (usize, usize) {
        let package = crate::test_support::package_identity();

        // Every user of the library gets the same shared interface and implementation.
        let request = compilation_request(package.clone(), source, ProductKind::Library)
            .with_dependency_interfaces([library.dependency.clone()]);

        let (_, native) = planned(request, ProductIdentity::try_new(package, "application"));

        let imported = |key: &CodegenInstanceKey| matches!(key.template(), MirUnitKey::ImportedExecutable(_));

        let generated = native
            .units()
            .iter()
            .flat_map(|unit| unit.instances())
            .map(|instance| instance.key())
            .filter(|key| imported(key))
            .collect::<BTreeSet<_>>();

        let used = native
            .mappings()
            .iter()
            .flat_map(|mappings| mappings.symbols())
            .filter_map(|mapping| match mapping.key() {
                CodegenSymbolKey::Instance(key) if imported(key) => Some(key),
                _ => None,
            })
            .collect::<BTreeSet<_>>();

        (used.difference(&generated).count(), generated.len())
    }

    fn compilation_request(package: PackageIdentity, source: &str, kind: ProductKind) -> crate::CompilationRequest {
        crate::CompilationRequest::with_options(
            package,
            vec![crate::test_support::source_input(source, 0)],
            crate::CompilationOptions::new(crate::WorkerBudget::serial(), kind, crate::SelectedTarget::baseline()),
        )
    }

    fn planned(
        request: crate::CompilationRequest,
        product: Option<ProductIdentity>,
    ) -> (crate::Compilation, Arc<crate::NativeProductPlan>) {
        let backend = Arc::new(
            bray_codegen_llvm::LlvmCodeGenerator::try_new().expect("fixture llvm code generator must be valid"),
        );

        let registry = bray_codegen::CodeGeneratorRegistry::try_new([Arc::clone(&backend) as Arc<dyn CodeGenerator>])
            .expect("fixture code generator registry must be valid");

        let codegen = bray_codegen::CodegenConfiguration::try_new(registry, backend.identity().clone())
            .expect("fixture codegen configuration must be valid");

        let compilation = crate::Compilation::load_with_codegen(request, codegen);

        assert!(
            !compilation.check_diagnostics().has_errors(),
            "{:#?}",
            compilation.check_diagnostics()
        );

        let native = compilation
            .native_product_plan(
                product.expect("fixture product identity must be valid"),
                crate::BuildConfiguration::Development,
                None,
                [],
                None,
            )
            .expect("fixture product must reach native planning");

        (compilation, native)
    }

    #[test]
    fn exact_binding_names_ignore_versions_and_selection() {
        let unit = exact_unit([
            definition("zeta", None, NativeDefinitionSelection::Ordinary),
            definition("beta", Some("V2"), NativeDefinitionSelection::Ordinary),
            definition("alpha", None, NativeDefinitionSelection::Ordinary),
            definition("beta", Some("V1"), NativeDefinitionSelection::Fallback),
        ]);

        let NativeUnitSummary::Exact { definitions, .. } = unit.summary() else {
            panic!("test unit must have exact definitions");
        };

        for candidate in ["", "aardvark", "alpha", "beta", "delta", "zeta", "zz"] {
            let expected = definitions.iter().find_map(|definition| {
                let name = definition.symbol().name().as_str();

                (name == candidate).then(|| name.to_owned())
            });

            assert_eq!(
                exact_native_binding_symbol(definitions, candidate).map(|name| name.as_str().to_owned()),
                expected,
                "binding lookup must preserve name-only semantics for {candidate:?}",
            );
        }

        assert!(exact_native_binding_symbol(&[], "alpha").is_none());
    }

    #[test]
    fn exact_binding_names_cover_large_mandatory_units_without_copying_names() {
        let unit = exact_unit(
            (0..10_000)
                .rev()
                .map(|index| definition(&format!("entry_{index:05}"), None, NativeDefinitionSelection::Ordinary)),
        );

        let NativeUnitSummary::Exact { definitions, .. } = unit.summary() else {
            panic!("test unit must have exact definitions");
        };

        for definition in definitions.iter() {
            let expected = definition.symbol().name().as_str();

            let actual = exact_native_binding_symbol(definitions, expected)
                .expect("every named definition in the mandatory unit must resolve");

            assert_eq!(actual.as_str(), expected);
            assert_eq!(actual.as_str().as_ptr(), expected.as_ptr());
        }

        assert!(exact_native_binding_symbol(definitions, "entry_10000").is_none());
    }

    fn definition(name: &str, version: Option<&str>, selection: NativeDefinitionSelection) -> NativeDefinition {
        NativeDefinition::new(
            NativeSymbolContract::new(
                shared_name(name),
                version.map(shared_name),
                NativeSymbolBinding::Weak,
                NativeSymbolPresence::Required,
            ),
            selection,
        )
    }

    fn shared_name(name: &str) -> NonEmptySharedStr {
        NonEmptySharedStr::try_new(name).expect("test native name must be nonempty")
    }

    fn exact_unit(definitions: impl IntoIterator<Item = NativeDefinition>) -> NativeUnit {
        NativeUnit::new(
            NativeContentDigest::new([0; 32]),
            NativeUnitKind::Object,
            NativeUnitSummary::Exact {
                definitions: definitions.into_iter().collect(),
                references: [].into(),
                roots: [].into(),
            },
            [],
        )
    }
}
