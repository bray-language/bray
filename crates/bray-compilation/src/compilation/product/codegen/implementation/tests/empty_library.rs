use super::support::compilation::{codegen_compilation, source_request_with_runtime, test_product_identity};
use crate::{CompilationOptions, PackageInterfaceExportRequest, ProductEmissionInputs, SelectedTarget, WorkerBudget};
use bray_emitter::{
    ArtifactKind, ArtifactRequirement, EmissionRequest, EmissionStatus, ReplacementPolicy, RequestedArtifact,
    RequestedArtifactDestination,
};
use bray_package_interface::{
    InterfaceLanguageRevision, InterfaceProductIdentity, InterfaceProductKind, PackageInterfaceIdentity,
};
use bray_symbols::ProductKind;
use bray_target::{NativeTarget, TargetOutputDescription, TargetOutputKind};

#[test]
#[ignore = "tier:native"]
fn a_library_without_generated_code_publishes_its_implementation() {
    let identity = PackageInterfaceIdentity::try_new(
        crate::test_support::package_identity(),
        crate::test_support::package_version(),
        InterfaceProductIdentity::try_new("application").expect("interface product identity must be valid"),
        InterfaceProductKind::Library,
        "public",
    )
    .expect("package interface identity must be valid");

    let request = source_request_with_runtime(
        &["module app;\n"],
        CompilationOptions::new(WorkerBudget::serial(), ProductKind::Library, SelectedTarget::baseline()),
    )
    .with_package_interface_export(PackageInterfaceExportRequest::new(identity, InterfaceLanguageRevision::new(0)));

    let (_, compilation) = codegen_compilation(request);

    let plan = compilation
        .native_product_plan(test_product_identity(), crate::BuildConfiguration::Development, None, [], None)
        .expect("a library without generated code must have a native plan");

    assert!(plan.units().is_empty());

    let kind = TargetOutputKind::PackageImplementation;
    let target = compilation.selected_target().profile().identity().clone();

    let native = NativeTarget::for_identity(&target).expect("the baseline target must be supported");
    let outputs = TargetOutputDescription::for_native(native, [kind]);

    let destination = bray_testing::temporary_directory();

    let request = EmissionRequest::try_new(
        test_product_identity(),
        ProductKind::Library,
        None,
        target,
        RequestedArtifactDestination::FilesystemDirectory(destination.path().into()),
        [RequestedArtifact::new(
            ArtifactKind::from(kind),
            ArtifactRequirement::Required,
        )],
        ReplacementPolicy::RequireAbsent,
    )
    .expect("library request must be valid");

    let outcome = compilation
        .emit_product(request, ProductEmissionInputs::new(&outputs).with_native_codegen(&plan))
        .expect("a library without generated code must emit its implementation");

    assert!(matches!(outcome.status(), EmissionStatus::Complete));

    let generation = outcome
        .generation()
        .expect("a filesystem destination must publish a generation");

    let [artifact] = outcome.artifacts().artifacts() else {
        panic!("only the implementation must be published");
    };

    assert_eq!(artifact.id().kind(), ArtifactKind::from(kind));

    let path = generation
        .artifact_path(artifact.id())
        .expect("a published artifact must have a path");

    assert!(path.is_file());
}
