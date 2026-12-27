use bray_codegen::{
    CodegenCallableSignature, CodegenIndirectParameterKind, CodegenParameterMapping, CodegenResultMapping,
    CodegenValueAttribute,
};
use bray_compiler_known::RepresentationRole;
use bray_ir::{MirGeneratedLifecycleRole, MirHelperReference};
use bray_symbols::testing::intern_type;
use bray_symbols::{CallableAbi, TypeData};

use super::targets::baseline_codegen_target;
use super::type_fixtures::realized_types;

use super::super::super::types::CodegenTypeRealization;
use crate::CancellationToken;
use crate::test_support::compilation;

#[test]
fn bray_abi_passes_large_composites_indirectly_and_rejects_unsized_values() {
    let compilation = compilation("module app;\n");
    let target = baseline_codegen_target();

    let values = compilation
        .semantic_value_store()
        .unwrap_or_else(|error| panic!("semantic values must be available: {error:?}"));

    let scalar = compilation
        .compiler_known_type(RepresentationRole::ScalarI32)
        .unwrap_or_else(|error| panic!("i32 must be available: {error:?}"));

    let generator = intern_type(values, TypeData::Generator(scalar));
    let slice = intern_type(values, TypeData::Slice(scalar));
    let mut mappings = realized_types(&compilation, &target, [generator, slice]);

    let signature = CodegenCallableSignature::new(
        [CodegenParameterMapping::direct(generator, None, [])],
        CodegenResultMapping::direct(generator, None, []),
        CallableAbi::Bray,
        false,
    );

    let classified = compilation
        .classify_codegen_signature(
            signature,
            &mut CodegenTypeRealization::new(&target, &CancellationToken::new(), &mut mappings),
        )
        .unwrap_or_else(|error| panic!("Bray ABI must classify: {error:?}"));

    assert!(matches!(
        classified.parameters(),
        [CodegenParameterMapping::Indirect { kind: CodegenIndirectParameterKind::ByValue, .. }]
    ));

    assert!(matches!(classified.result(), CodegenResultMapping::Indirect { .. }));

    let unsized_signature = CodegenCallableSignature::new(
        [CodegenParameterMapping::direct(slice, None, [])],
        CodegenResultMapping::Void,
        CallableAbi::Bray,
        false,
    );

    let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        compilation.classify_codegen_signature(
            unsized_signature,
            &mut CodegenTypeRealization::new(&target, &CancellationToken::new(), &mut mappings),
        )
    }))
    .expect_err("compiler invariant must panic");

    let message = bray_testing::panic_payload_text(panic.as_ref());

    assert!(message.contains("UnsizedTypeByValue"));
}

#[test]
fn only_the_frame_of_an_async_end_keeps_the_addresses_of_the_failure() {
    let compilation = compilation("module app;\n");
    let target = baseline_codegen_target();
    let cancellation = CancellationToken::new();

    let ty = compilation
        .compiler_known_type(RepresentationRole::ScalarI32)
        .unwrap_or_else(|error| panic!("i32 must be available: {error:?}"));

    let framed = MirHelperReference::LifecycleFrame { role: MirGeneratedLifecycleRole::Destroy, ty };

    for (reference, kept) in [
        (MirHelperReference::Destroy(ty), [true, false, false]),
        (framed, [true, true, true]),
    ] {
        let signature = compilation
            .generated_lifecycle_signature(&reference, &cancellation)
            .unwrap_or_else(|error| panic!("the signature of {reference:?} must resolve: {error:?}"));

        let mut types = signature
            .parameters()
            .iter()
            .map(|parameter| match parameter {
                CodegenParameterMapping::Direct { ty, .. } => *ty,
                _ => panic!("a semantic parameter is direct: {parameter:?}"),
            })
            .collect::<Vec<_>>();

        if let CodegenResultMapping::Direct { ty, .. } = signature.result() {
            types.push(*ty);
        }

        let mut mappings = realized_types(&compilation, &target, types);

        let classified = compilation
            .classify_codegen_signature(
                signature,
                &mut CodegenTypeRealization::new(&target, &cancellation, &mut mappings),
            )
            .unwrap_or_else(|error| panic!("the signature of {reference:?} must classify: {error:?}"));

        let addresses = classified
            .parameters()
            .iter()
            .map(|parameter| match parameter {
                CodegenParameterMapping::Direct { attributes, .. } => {
                    !attributes.contains(&CodegenValueAttribute::NotKept)
                }
                _ => panic!("an address is a direct argument: {parameter:?}"),
            })
            .collect::<Vec<_>>();

        assert_eq!(addresses, kept, "{reference:?}");
    }
}
