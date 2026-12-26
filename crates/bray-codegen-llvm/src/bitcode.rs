use bray_base::Cancellation;
use bray_codegen::{
    ArtifactContent, BackendArtifactKind, BackendBitcodeOptimizationOutcome, BackendBitcodeOptimizer, CodegenFailure,
};
use bray_target::ObjectFormat;
use inkwell::context::Context;
use inkwell::module::Module;

use crate::machine::LlvmTargetMachine;

/// LLVM stores the bitcode that its embedding pass writes in this global.
const EMBEDDED_BITCODE_GLOBAL: &str = "llvm.embedded.object";

/// Parses complete bitcode bytes, preserving LLVM's rejection report for external inputs.
pub fn parse_bitcode<'context>(bytes: &[u8], context: &'context Context) -> Result<Module<'context>, CodegenFailure> {
    let buffer = inkwell::memory_buffer::MemoryBuffer::create_from_memory_range(bytes, "bitcode module");

    Module::parse_bitcode_from_buffer(&buffer, context).map_err(CodegenFailure::backend_library)
}

/// Serializes an LLVM module to bitcode bytes.
pub fn bitcode_bytes(module: &Module<'_>) -> Vec<u8> {
    module.write_bitcode_to_memory().as_slice().to_vec()
}

/// Serializes a module with the summary and hash that thin link-time optimization needs.
///
/// LLVM's C interface writes a summary only through its embedding pass, which supports ELF and COFF and adds a global to
/// the module. The host optimizer covers Mach-O.
pub(crate) fn thin_lto_bitcode(
    machine: &LlvmTargetMachine,
    module: &Module<'_>,
    object_format: ObjectFormat,
    host: Option<&dyn BackendBitcodeOptimizer>,
    cancellation: &dyn Cancellation,
) -> Result<BackendBitcodeOptimizationOutcome, CodegenFailure> {
    if matches!(object_format, ObjectFormat::Elf | ObjectFormat::Coff) {
        // The summary refers to symbols by identities that a separate pass assigns.
        machine.run_passes(module, "assign-guid,embed-bitcode<thinlto>")?;

        let initializer = module
            .get_global(EMBEDDED_BITCODE_GLOBAL)
            .and_then(|global| global.get_initializer())
            .expect("LLVM's embedding pass must define the embedded bitcode")
            .into_array_value();

        let bytes = initializer
            .as_const_string()
            .expect("LLVM's embedding pass must define the embedded bitcode as bytes");

        return content(bytes).map(BackendBitcodeOptimizationOutcome::Complete);
    }

    host.ok_or(CodegenFailure::InvalidConfiguration)?
        .add_thin_lto_summary(&content(bitcode_bytes(module))?, cancellation)
}

fn content(bytes: impl Into<std::sync::Arc<[u8]>>) -> Result<ArtifactContent, CodegenFailure> {
    ArtifactContent::try_new(bytes)
        .map_err(|cause| CodegenFailure::invalid_artifact_content(BackendArtifactKind::BackendBitcode, cause))
}

#[cfg(test)]
mod tests {
    use bray_testing::TemporaryFile;
    use inkwell::context::Context;
    use inkwell::memory_buffer::MemoryBuffer;
    use inkwell::module::Module;

    use super::bitcode_bytes;

    #[test]
    fn serialized_bitcode_excludes_the_memory_buffer_terminator() {
        let context = Context::create();
        let module = context.create_module("bitcode.serialization");
        let bytes = bitcode_bytes(&module);

        assert_eq!(bytes.len() % 4, 0);

        let file = TemporaryFile::write("serialization.bc", &bytes);

        let buffer = MemoryBuffer::create_from_file(file.path())
            .unwrap_or_else(|error| panic!("serialized bitcode must be readable: {error}"));

        assert!(Module::parse_bitcode_from_buffer(&buffer, &context).is_ok());
    }
}
