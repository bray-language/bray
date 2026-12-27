use crate::compilation::product::codegen::ConcreteCodegenRoot;
use crate::compilation::product::specialization::ConcreteCodegenReachability;
use crate::{
    CancellationToken, CompilationOptions, CompilationRequest, NativeProductPlan, NativeProductPlanningError,
    SelectedTarget, WorkerBudget,
};
use bray_codegen::{CodeGenerator, CodeGeneratorRegistry, CodegenConfiguration, CodegenOptions, CodegenTarget};
use bray_symbols::{PackageIdentity, ProductIdentity, ProductKind};
use std::sync::Arc;

pub(in super::super) fn codegen_compilation(
    request: CompilationRequest,
) -> (Arc<bray_codegen_llvm::LlvmCodeGenerator>, crate::Compilation) {
    let (backend, codegen) = codegen_configuration();

    let compilation = crate::Compilation::load_with_codegen(request, codegen);

    assert!(
        !compilation.check_diagnostics().has_errors(),
        "{:#?}",
        compilation.check_diagnostics()
    );

    (backend, compilation)
}

/// Assigns source identities in order and imports the target's cached test runtime library.
pub(in super::super) fn source_request_with_runtime(
    sources: &[&str],
    options: CompilationOptions,
) -> CompilationRequest {
    let runtime_dependency = crate::test_support::runtime_standard_library_dependency(options.selected_target());

    CompilationRequest::with_options(
        crate::test_support::package_identity(),
        sources
            .iter()
            .enumerate()
            .map(|(identity, source)| {
                crate::test_support::source_input(
                    source,
                    u32::try_from(identity).unwrap_or_else(|_| panic!("test source identity must fit u32")),
                )
            })
            .collect(),
        options,
    )
    .with_dependency_interfaces([runtime_dependency])
}

/// Compiles `source` as a part of the standard library, together with the sources of its raw buffers.
pub(in super::super) fn memory_library_request(source: &str) -> CompilationRequest {
    macro_rules! standard_library_source {
        ($path:literal) => {
            include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../standard-library/std/src/", $path))
        };
    }

    let sources = [
        standard_library_source!("std.bray"),
        standard_library_source!("memory/pointer.bray"),
        standard_library_source!("memory/storage.bray"),
        standard_library_source!("memory/allocation.bray"),
        standard_library_source!("numeric/policy.bray"),
        standard_library_source!("numeric/limits.bray"),
        standard_library_source!("memory/buffer.bray"),
        standard_library_source!("memory/function.bray"),
        crate::test_support::RUNTIME_MEMORY_SOURCE,
        crate::test_support::RUNTIME_TEXT_SOURCE,
        source,
    ];

    CompilationRequest::with_options(
        memory_library_identity().package().clone(),
        (0_u32..)
            .zip(sources)
            .map(|(identity, source)| crate::test_support::source_input(source, identity))
            .collect(),
        CompilationOptions::new(WorkerBudget::serial(), ProductKind::Library, SelectedTarget::baseline()),
    )
    .with_standard_library_source_authority()
}

pub(in super::super) fn memory_library_identity() -> ProductIdentity {
    let package = PackageIdentity::try_new("std").expect("fixture package identity must be valid");

    ProductIdentity::try_new(package, "buffer").expect("fixture product identity must be valid")
}

pub(in super::super) fn test_product_identity() -> ProductIdentity {
    ProductIdentity::try_new(crate::test_support::package_identity(), "application")
        .unwrap_or_else(|| panic!("test product identity must be valid"))
}

/// Plans the development native product of a compilation without a runtime artifact or linker.
pub(in super::super) fn development_native_plan(
    compilation: &crate::Compilation,
) -> Result<Arc<NativeProductPlan>, Arc<NativeProductPlanningError>> {
    compilation.native_product_plan(test_product_identity(), crate::BuildConfiguration::Development, None, [], None)
}

/// Returns the code-generation target that a compilation selected.
pub(in super::super) fn selected_codegen_target(compilation: &crate::Compilation) -> CodegenTarget {
    compilation
        .selected_target()
        .codegen_target()
        .expect("test target must support codegen")
}

/// Resolves the concrete code-generation roots of a compilation's product.
pub(in super::super) fn product_roots(
    compilation: &crate::Compilation,
) -> Result<Vec<ConcreteCodegenRoot>, NativeProductPlanningError> {
    let semantic = compilation.product_semantics()?;

    compilation.product_root_instances(
        semantic.value(),
        None,
        &selected_codegen_target(compilation),
        &CancellationToken::new(),
    )
}

/// Resolves the product roots of a compilation and closes their code-generation reachability.
pub(in super::super) fn product_codegen_reachability(
    compilation: &crate::Compilation,
    options: CodegenOptions,
) -> Result<ConcreteCodegenReachability, NativeProductPlanningError> {
    compilation.codegen_reachability(
        product_roots(compilation)?,
        None,
        &selected_codegen_target(compilation),
        options,
        &CancellationToken::new(),
    )
}

pub(in super::super) fn codegen_configuration() -> (Arc<bray_codegen_llvm::LlvmCodeGenerator>, CodegenConfiguration) {
    let backend = Arc::new(
        bray_codegen_llvm::LlvmCodeGenerator::try_new()
            .unwrap_or_else(|error| panic!("LLVM backend must initialize: {error:?}")),
    );

    let registry = CodeGeneratorRegistry::try_new([Arc::clone(&backend) as Arc<dyn CodeGenerator>])
        .unwrap_or_else(|error| panic!("LLVM backend must register: {error:?}"));

    let codegen = CodegenConfiguration::try_new(registry, backend.identity().clone())
        .unwrap_or_else(|error| panic!("LLVM backend must select: {error:?}"));

    (backend, codegen)
}
