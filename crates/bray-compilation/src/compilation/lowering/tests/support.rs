use bray_bound_tree::{BoundUnitKey, BoundUnitKind};
use bray_diagnostics::DiagnosticResult;
use bray_ir::MirUnit;
use bray_lowering::LoweredUnit;
use bray_symbols::{PackageIdentity, ProductKind};

use crate::test_support::{core_library_dependency, source_inputs};
use crate::{
    Compilation, CompilationOptions, CompilationRequest, DependencyInterfaceInput, SelectedTarget, WorkerBudget,
};

/// Compiles sources as a part of the standard library, with the package `core`.
pub(super) fn standard_library_part(sources: &[&str]) -> Compilation {
    library_part("std", sources, [core_library_dependency(&SelectedTarget::baseline())])
}

/// Compiles a few sources of the package `core` alone.
pub(super) fn core_library_part(sources: &[&str]) -> Compilation {
    library_part("core", sources, [])
}

fn library_part<const N: usize>(
    package: &str,
    sources: &[&str],
    dependencies: [DependencyInterfaceInput; N],
) -> Compilation {
    let request = CompilationRequest::with_options(
        PackageIdentity::try_new(package).expect("the name of the package is valid"),
        source_inputs(sources),
        CompilationOptions::new(WorkerBudget::serial(), ProductKind::Library, SelectedTarget::baseline()),
    )
    .with_standard_library_source_authority()
    .with_dependency_interfaces(dependencies);

    Compilation::load(request)
}

/// Returns the body key of the only source destructor.
pub(super) fn destructor_body_key(compilation: &Compilation) -> BoundUnitKey {
    compilation
        .declared_unit_keys()
        .expect("fixture declarations must resolve their units")
        .into_iter()
        .find(|key| {
            key.kind() == BoundUnitKind::CallableBody
                && key.declared_owner().kind() == bray_symbols::SymbolKind::Destructor
        })
        .expect("fixture must declare a destructor body")
}

/// Returns the MIR of a lowering result and asserts that lowering established valid MIR.
pub(super) fn lowered_mir(result: &DiagnosticResult<Option<LoweredUnit>>) -> &MirUnit {
    let mir = crate::test_support::lowered_mir(result);

    assert_eq!(mir.validate(), Ok(()), "lowering must establish valid MIR for {:?}", mir.key());

    mir
}

pub(super) fn declared_unit_key(compilation: &Compilation, kind: BoundUnitKind) -> BoundUnitKey {
    compilation
        .declared_unit_keys()
        .unwrap_or_else(|error| panic!("declared units must be available: {error:?}"))
        .into_iter()
        .find(|key| key.kind() == kind)
        .unwrap_or_else(|| panic!("test source must contain a {kind:?} unit"))
}

/// Returns the constant messages of the assertion reports in `mir`.
pub(super) fn reported_messages(compilation: &crate::Compilation, mir: &bray_ir::MirUnit) -> Vec<String> {
    let values = compilation.semantic_value_store().expect("compilation retains its value store");

    mir.operations()
        .iter()
        .filter_map(|operation| match operation.kind() {
            bray_ir::MirOperationKind::PanicReport {
                cause: bray_ir::MirPanicCause::Assertion(Some(bray_ir::MirOperand::Constant { value, .. })),
                ..
            } => match values.constant_value_data(*value).kind() {
                bray_symbols::ConstantValueKind::String(message) => Some(message.to_string()),
                kind => panic!("an assertion message is a string: {kind:?}"),
            },
            _ => None,
        })
        .collect()
}
