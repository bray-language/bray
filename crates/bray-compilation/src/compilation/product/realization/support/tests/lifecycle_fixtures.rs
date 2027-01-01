use bray_ir::{MirHelperReference, MirOperationKind, MirUnit, MirUnitId};

use crate::{CancellationToken, Compilation};

pub(super) fn generated_lifecycle(compilation: &Compilation, reference: MirHelperReference, unit: u32) -> MirUnit {
    let instance = compilation
        .concrete_codegen_lifecycle(reference)
        .expect("lifecycle instance must realize");

    let reference = instance
        .generated_lifecycle_reference()
        .expect("generated lifecycle payload must be retained");

    compilation
        .codegen_generated_lifecycle_mir(instance.key(), reference, MirUnitId::new(unit), &CancellationToken::new())
        .expect("generated lifecycle MIR must realize")
}

/// Returns a frame body with the lifecycle work of its value ends composed into the frame.
pub(in crate::compilation) fn composed_lifecycle(compilation: &Compilation, mir: &MirUnit) -> MirUnit {
    let cancellation = CancellationToken::new();

    let context = crate::compilation::product::realization::synthetic::CompilationSyntheticLoweringContext::new(
        compilation,
        None,
        &cancellation,
    )
    .expect("the synthetic lowering context is valid");

    bray_lowering::expand_lifecycle_continuations(&context, mir)
        .expect("the lifecycle work of the body lowers")
        .expect("the body ends a value whose lifecycle can suspend")
}

pub(super) fn reachable_cleanup_operations(mir: &MirUnit, entry: bray_ir::MirBlockId) -> Vec<&MirOperationKind> {
    let mut operations = std::collections::BTreeMap::new();

    for id in bray_ir::reachable_blocks(mir, [entry], &Default::default()) {
        let block = mir.block(id).expect("cleanup block must exist");

        for id in block.operations() {
            let operation = mir.operation(*id).expect("cleanup operation must exist").kind();

            if matches!(operation, MirOperationKind::Cleanup { .. } | MirOperationKind::Destroy { .. }) {
                operations.insert(*id, operation);
            }
        }
    }

    operations.into_values().collect()
}

pub(super) fn standard_memory_request(source: &str, imported: bool) -> crate::CompilationRequest {
    use crate::test_support::{core_library_dependency, core_library_request, package_identity, source_inputs};

    if imported {
        return crate::CompilationRequest::new(package_identity(), source_inputs(&[source]))
            .with_dependency_interfaces([core_library_dependency(&crate::SelectedTarget::baseline())]);
    }

    core_library_request(&crate::SelectedTarget::baseline(), source)
}
