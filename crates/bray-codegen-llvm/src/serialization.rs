use std::ffi::CString;

use bray_codegen::{ArtifactContent, BackendArtifactKind, CodegenFailure};
use bray_target::ObjectFormat;
use inkwell::llvm_sys::core::LLVMSetSection;
use inkwell::module::{Linkage, Module};
use inkwell::targets::FileType;
use inkwell::types::BasicTypeEnum;
use inkwell::values::{AsValueRef, GlobalValue};

use crate::bitcode::bitcode_bytes;
use crate::machine::LlvmTargetMachine;

/// Whether another artifact of a module follows the one that is being serialized.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ModuleUse {
    /// Another artifact follows and needs the module as it is.
    Kept,
    /// This is the last artifact of the module.
    Last,
}

pub(crate) fn serialize_artifact(
    machine: &LlvmTargetMachine,
    module: &Module<'_>,
    kind: BackendArtifactKind,
    module_use: ModuleUse,
) -> Result<ArtifactContent, CodegenFailure> {
    let bytes = match kind {
        BackendArtifactKind::RelocatableObject => machine_code(machine, module, FileType::Object, module_use)
            .map_err(|failure| artifact_serialization_failure(kind, failure))?,
        BackendArtifactKind::Assembly => machine_code(machine, module, FileType::Assembly, module_use)
            .map_err(|failure| artifact_serialization_failure(kind, failure))?,
        // The caller selects the module state. Unoptimized IR is printed before the pipeline runs.
        BackendArtifactKind::BackendIr | BackendArtifactKind::UnoptimizedBackendIr => {
            module.print_to_string().to_bytes().to_vec()
        }
        BackendArtifactKind::BackendBitcode => bitcode_bytes(module),
        BackendArtifactKind::ExecutableModule | BackendArtifactKind::DebugCompanion => {
            return Err(CodegenFailure::UnsupportedArtifact(kind));
        }
    };

    ArtifactContent::try_new(bytes).map_err(|cause| CodegenFailure::invalid_artifact_content(kind, cause))
}

/// Generates machine code, which rewrites the module it runs on. A module that is still needed is copied first.
fn machine_code(
    machine: &LlvmTargetMachine,
    module: &Module<'_>,
    file_type: FileType,
    module_use: ModuleUse,
) -> Result<Vec<u8>, CodegenFailure> {
    let copy = (module_use == ModuleUse::Kept).then(|| module.clone());
    let module = copy.as_ref().unwrap_or(module);

    separate_functions(machine, module);
    separate_constants(machine, module);

    machine.serialize(module, file_type)
}

/// Puts a global in a section with exactly this name.
#[expect(
    unsafe_code,
    reason = "Inkwell 0.11.0 on a macOS host changes the section name to the Mach-O form for every target"
)]
fn set_section(value: GlobalValue<'_>, name: &str) {
    let name = CString::new(name).expect("a section name has no NUL byte");

    // SAFETY: The handle belongs to a live module, and LLVM copies the terminated name.
    unsafe { LLVMSetSection(value.as_value_ref(), name.as_ptr()) };
}

/// Puts every function in its own section, so that linkers can drop the unused ones.
fn separate_functions(machine: &LlvmTargetMachine, module: &Module<'_>) {
    for function in module.get_functions().filter(|function| function.count_basic_blocks() > 0) {
        let value = function.as_global_value();

        if value.get_section().is_some() {
            continue;
        }

        let name = function.get_name().to_string_lossy();

        match machine.object_format() {
            ObjectFormat::Elf => set_section(value, &format!(".text.{name}")),
            // COFF linkers drop and fold only COMDAT sections. Bray functions have no observable address identity, so
            // identical ones may fold. LLVM rejects private COMDATs, and weak functions may have several definitions.
            ObjectFormat::Coff
                if value.get_comdat().is_none()
                    && matches!(function.get_linkage(), Linkage::External | Linkage::Internal) =>
            {
                crate::comdat::attach_unique(module, value, &name);
            }
            // Mach-O linkers drop single functions.
            ObjectFormat::Coff | ObjectFormat::MachO | ObjectFormat::WebAssembly | ObjectFormat::Xcoff => {}
        }
    }
}

/// Puts every constant that only this module uses in its own section. A constant that shares its section with others stays
/// in the program when linkers drop the functions that use it.
fn separate_constants(machine: &LlvmTargetMachine, module: &Module<'_>) {
    for constant in module.get_globals().filter(|global| global.is_constant()) {
        let only_here = matches!(constant.get_linkage(), Linkage::Private | Linkage::Internal);

        if !only_here || constant.get_section().is_some() || constant.get_comdat().is_some() {
            continue;
        }

        let Some(value) = constant.get_initializer() else {
            continue;
        };

        // LLVM rejects private COMDATs, and Mach-O linkers drop single constants only when their symbols have a name.
        constant.set_linkage(Linkage::Internal);

        let name = constant.get_name().to_string_lossy();

        match machine.object_format() {
            // The loader writes addresses, so they can't be in a section that is never writable.
            ObjectFormat::Elf if holds_address(value.get_type()) => {
                set_section(constant, &format!(".data.rel.ro.{name}"));
            }
            ObjectFormat::Elf => set_section(constant, &format!(".rodata.{name}")),
            ObjectFormat::Coff => crate::comdat::attach_unique(module, constant, &name),
            ObjectFormat::MachO | ObjectFormat::WebAssembly | ObjectFormat::Xcoff => {}
        }
    }
}

fn holds_address(ty: BasicTypeEnum<'_>) -> bool {
    match ty {
        BasicTypeEnum::PointerType(_) => true,
        BasicTypeEnum::ArrayType(array) => holds_address(array.get_element_type()),
        BasicTypeEnum::StructType(product) => product.get_field_types_iter().any(holds_address),
        BasicTypeEnum::IntType(_)
        | BasicTypeEnum::FloatType(_)
        | BasicTypeEnum::VectorType(_)
        | BasicTypeEnum::ScalableVectorType(_) => false,
    }
}

pub(crate) fn native_unit(
    content: &ArtifactContent,
    kind: BackendArtifactKind,
    target: &bray_codegen::CodegenTarget,
) -> Option<bray_native_artifact::NativeUnit> {
    use bray_native_artifact::{NativeContentDigest, NativeUnit, NativeUnitKind, scan_object_unit_summary};

    if kind != BackendArtifactKind::RelocatableObject {
        return None;
    }

    let bytes = content.bytes();
    let digest = bray_base::sha256(bytes);

    let summary = scan_object_unit_summary(bytes)
        .unwrap_or_else(|error| panic!("final compiler-produced object must be readable: {error}"));

    // Native targets use hosted C ABIs. LLVM can introduce runtime calls during
    // optimization and object emission, after the IR's declarations are known.
    // Retain the target runtime when this unit is imported independently.
    let runtime_library = match target.machine().object_format() {
        ObjectFormat::Elf => Some("c"),
        ObjectFormat::MachO => Some("System"),
        ObjectFormat::Coff => Some("msvcrt"),
        ObjectFormat::WebAssembly | ObjectFormat::Xcoff => None,
    };

    let native_link = runtime_library.map(|library| {
        bray_symbols::NativeLinkRequirement::new(
            bray_base::NonEmptySharedStr::try_new(library).expect("hosted runtime library name is nonempty"),
            bray_symbols::NativeLinkKind::System,
        )
    });

    Some(NativeUnit::new(
        NativeContentDigest::new(digest),
        NativeUnitKind::Object,
        summary,
        native_link,
    ))
}

fn artifact_serialization_failure(artifact: BackendArtifactKind, failure: CodegenFailure) -> CodegenFailure {
    match failure {
        CodegenFailure::BackendLibrary { report } => CodegenFailure::ArtifactSerialization { artifact, report },
        failure => failure,
    }
}

#[cfg(test)]
mod tests {
    use bray_codegen::{BackendArtifactKind, CodegenTarget};
    use bray_target::NativeTarget;
    use inkwell::context::Context;
    use inkwell::memory_buffer::MemoryBuffer;

    use super::{ModuleUse, native_unit, serialize_artifact};

    const CONSTANTS: &str = r#"
        @table = private unnamed_addr constant [5 x i64] [i64 1, i64 2, i64 3, i64 4, i64 5]
        @names = private unnamed_addr constant [1 x { ptr, i64 }] [{ ptr, i64 } { ptr @table, i64 5 }]

        define ptr @unused() {
          ret ptr @names
        }
    "#;

    #[test]
    fn emitted_native_units_retain_their_hosted_runtime_dependency() {
        for (target, library, tls_symbol) in [
            (NativeTarget::X86_64LinuxGnu, "c", Some("__tls_get_addr")),
            (NativeTarget::Aarch64LinuxGnu, "c", None),
            (NativeTarget::X86_64WindowsMsvc, "msvcrt", Some("_tls_index")),
            (NativeTarget::Aarch64WindowsMsvc, "msvcrt", Some("_tls_index")),
            (NativeTarget::X86_64MacOs, "System", Some("__tlv_bootstrap")),
            (NativeTarget::Aarch64MacOs, "System", Some("__tlv_bootstrap")),
        ] {
            for thread_local in [false, true] {
                let context = Context::create();

                let qualifier = if thread_local {
                    "thread_local "
                } else {
                    ""
                };

                let ir = format!(
                    r#"
                    @storage = {qualifier}global i32 0

                    define i32 @read_storage() {{
                        %value = load i32, ptr @storage
                        ret i32 %value
                    }}
                "#
                );

                let buffer = MemoryBuffer::create_from_memory_range_copy(ir.as_bytes(), "TLS dependency");
                let module = context.create_module_from_ir(buffer).expect("fixture IR is valid");
                let target = CodegenTarget::for_native(target);
                let machine = crate::machine::LlvmTargetMachine::create(&target).expect("native target is supported");

                machine.configure_module(&module);

                let content =
                    serialize_artifact(&machine, &module, BackendArtifactKind::RelocatableObject, ModuleUse::Last)
                        .expect("LLVM emits the native object");

                let unit = native_unit(&content, BackendArtifactKind::RelocatableObject, &target)
                    .expect("native object has a dependency summary");

                let expected = tls_symbol.filter(|_| thread_local);

                if let Some(symbol) = expected {
                    assert!(
                        unit.summary()
                            .references()
                            .iter()
                            .any(|reference| { reference.name().as_str() == symbol })
                    );
                }

                let libraries = unit
                    .native_links()
                    .iter()
                    .map(|link| (link.name(), link.kind()))
                    .collect::<Vec<_>>();

                assert_eq!(libraries, [(library, bray_symbols::NativeLinkKind::System)]);
            }
        }
    }

    #[test]
    fn functions_have_sections_that_linkers_can_drop() {
        let context = Context::create();

        let source = "define void @used() {\n  ret void\n}\n\ndefine void @unused() {\n  ret void\n}\n";
        let buffer = MemoryBuffer::create_from_memory_range_copy(source.as_bytes(), "functions");
        let module = context.create_module_from_ir(buffer).expect("fixture IR is valid");

        let elf = [".text.used,", ".text.unused,"];

        let coff = [
            ".text,\"xr\",one_only,used\n",
            ".text,\"xr\",one_only,unused\n",
        ];

        for (target, sections) in [
            (NativeTarget::X86_64LinuxGnu, elf),
            (NativeTarget::Aarch64LinuxGnu, elf),
            (NativeTarget::X86_64WindowsMsvc, coff),
            (NativeTarget::Aarch64WindowsMsvc, coff),
        ] {
            let target = CodegenTarget::for_native(target);
            let machine = crate::machine::LlvmTargetMachine::create(&target).expect("native target is supported");

            machine.configure_module(&module);

            let content = serialize_artifact(&machine, &module, BackendArtifactKind::Assembly, ModuleUse::Kept)
                .expect("LLVM emits the assembly");

            let bytes = content.bytes();
            let assembly = std::str::from_utf8(bytes).expect("the assembly is text");

            for section in sections {
                assert!(assembly.contains(&format!(".section\t{section}")), "{assembly}");
            }
        }
    }

    #[test]
    fn constants_have_sections_that_linkers_can_drop() {
        let context = Context::create();

        let buffer = MemoryBuffer::create_from_memory_range_copy(CONSTANTS.as_bytes(), "constants");
        let module = context.create_module_from_ir(buffer).expect("fixture IR is valid");

        let elf = [
            ".section\t.rodata.table,\"a\"",
            ".section\t.data.rel.ro.names,\"aw\"",
        ];

        let coff = [
            ".section\t.rdata,\"dr\",one_only,table\n",
            ".section\t.rdata,\"dr\",one_only,names\n",
        ];

        // A symbol without the prefix of a local label starts a part that the linker can drop.
        let mach_o = ["\n_table:\n", "\n_names:\n"];

        for (target, sections) in [
            (NativeTarget::X86_64LinuxGnu, elf),
            (NativeTarget::Aarch64LinuxGnu, elf),
            (NativeTarget::X86_64WindowsMsvc, coff),
            (NativeTarget::Aarch64WindowsMsvc, coff),
            (NativeTarget::X86_64MacOs, mach_o),
            (NativeTarget::Aarch64MacOs, mach_o),
        ] {
            let target = CodegenTarget::for_native(target);
            let machine = crate::machine::LlvmTargetMachine::create(&target).expect("native target is supported");

            machine.configure_module(&module);

            let content = serialize_artifact(&machine, &module, BackendArtifactKind::Assembly, ModuleUse::Kept)
                .expect("LLVM emits the assembly");

            let assembly = std::str::from_utf8(content.bytes()).expect("the assembly is text");

            for section in sections {
                assert!(assembly.contains(section), "{assembly}");
            }
        }
    }

    #[test]
    fn the_linker_can_choose_among_objects_with_separate_constants() {
        let context = Context::create();
        let buffer = MemoryBuffer::create_from_memory_range_copy(CONSTANTS.as_bytes(), "constants");
        let module = context.create_module_from_ir(buffer).expect("fixture IR is valid");

        for target in NativeTarget::ALL {
            let target = CodegenTarget::for_native(target);
            let machine = crate::machine::LlvmTargetMachine::create(&target).expect("native target is supported");

            machine.configure_module(&module);

            let content =
                serialize_artifact(&machine, &module, BackendArtifactKind::RelocatableObject, ModuleUse::Kept)
                    .expect("LLVM emits the object");

            let unit = native_unit(&content, BackendArtifactKind::RelocatableObject, &target)
                .expect("native object has a dependency summary");

            // A program keeps every object that the summary can't describe.
            assert!(
                matches!(unit.summary(), bray_native_artifact::NativeUnitSummary::Exact { .. }),
                "{target:?}: {:?}",
                unit.summary()
            );
        }
    }

    #[test]
    fn machine_code_is_the_same_whether_or_not_the_module_is_kept() {
        crate::initialization::initialize();

        let context = inkwell::context::Context::create();

        // Code generation lowers the object size query, so it would rewrite this function in place.
        let source = r#"
            target triple = "x86_64-unknown-linux-gnu"

            declare i64 @llvm.objectsize.i64.p0(ptr, i1, i1, i1)

            define i64 @size(ptr %pointer) {
              %size = call i64 @llvm.objectsize.i64.p0(ptr %pointer, i1 false, i1 false, i1 false)
              ret i64 %size
            }
        "#;

        let target = bray_codegen::CodegenTarget::for_native(bray_target::NativeTarget::X86_64LinuxGnu);
        let machine = crate::machine::LlvmTargetMachine::create(&target).expect("the test target has a machine");

        for kind in [
            bray_codegen::BackendArtifactKind::RelocatableObject,
            bray_codegen::BackendArtifactKind::Assembly,
        ] {
            let buffer =
                inkwell::memory_buffer::MemoryBuffer::create_from_memory_range_copy(source.as_bytes(), "module");

            let module = context.create_module_from_ir(buffer).expect("the test module parses");
            let before = module.print_to_string().to_string();

            let kept = super::serialize_artifact(&machine, &module, kind, ModuleUse::Kept);

            assert_eq!(module.print_to_string().to_string(), before, "{kind:?}");

            let last = super::serialize_artifact(&machine, &module, kind, ModuleUse::Last);

            assert_eq!(
                kept.expect("machine code serializes"),
                last.expect("machine code serializes"),
                "{kind:?}"
            );
        }
    }
}
