use std::hash::Hasher as _;

use bray_base::{StableDigestHasher, lowercase_hex};
use bray_runtime_interface::NATIVE_PANIC_SOURCE_FIELDS;
use bray_source::{SourceId, SourceVersion};
use inkwell::AddressSpace;
use inkwell::context::Context;
use inkwell::module::Module;
use inkwell::values::{BasicValueEnum, GlobalValue, PointerValue};

use super::core::panic_field_type;

/// The identity of a source file that a panic report names.
#[derive(Clone, Copy)]
pub(crate) struct PanicSourceFile {
    pub(crate) namespace: [u8; 32],
    pub(crate) source: SourceId,
    pub(crate) version: SourceVersion,
}

/// Publishes the constant that all panics of a source file pass to the runtime.
///
/// Every place that can panic passes its address, which takes far less code than the identity itself.
pub(crate) fn publish_panic_source<'context>(
    context: &'context Context,
    module: &Module<'context>,
    target: &bray_codegen::CodegenTarget,
    file: Option<PanicSourceFile>,
    provider: Option<GlobalValue<'context>>,
) -> PointerValue<'context> {
    let ty = context.struct_type(&NATIVE_PANIC_SOURCE_FIELDS.map(|field| panic_field_type(context, field)), false);

    let identity = file.map_or([0; 5], |file| {
        let mut words = [0; 5];

        words[0] = file.version.raw();

        for (word, bytes) in words[1..].iter_mut().zip(file.namespace.as_chunks::<8>().0) {
            *word = u64::from_le_bytes(*bytes);
        }

        words
    });

    let source = file.map_or(0, |file| file.source.raw());

    let mut fields = vec![
        context.i32_type().const_int(u64::from(file.is_some()), false).into(),
        context.i32_type().const_int(u64::from(source), false).into(),
    ];

    fields.extend(identity.map(|word| BasicValueEnum::from(context.i64_type().const_int(word, false))));

    fields.push(
        provider
            .map_or_else(
                || context.ptr_type(AddressSpace::default()).const_null(),
                |provider| provider.as_pointer_value(),
            )
            .into(),
    );

    let mut hasher = StableDigestHasher::new();

    hasher.write(b"bray.panic.source\0");
    hasher.write_u8(u8::from(file.is_some()));
    hasher.write_u32(source);

    for word in identity {
        hasher.write_u64(word);
    }

    if let Some(provider) = provider {
        hasher.write(provider.get_name().to_bytes());
    }

    let name = format!("bray.constant.source.{}", lowercase_hex(&hasher.finalize()));

    crate::translation::publish_shared_constant(module, target, &name, ty.const_named_struct(&fields).into())
        .as_pointer_value()
}

#[cfg(test)]
mod tests {
    use bray_source::{SourceId, SourceVersion};
    use inkwell::context::Context;

    use super::{PanicSourceFile, publish_panic_source};

    #[test]
    fn panics_of_one_source_file_share_a_constant() {
        let context = Context::create();
        let module = context.create_module("panic-source");
        let target = bray_codegen::CodegenTarget::for_native(bray_target::NativeTarget::X86_64LinuxGnu);

        let file = |source| {
            Some(PanicSourceFile {
                namespace: [7; 32],
                source: SourceId::new(source),
                version: SourceVersion::new(3),
            })
        };

        let first = publish_panic_source(&context, &module, &target, file(1), None);
        let again = publish_panic_source(&context, &module, &target, file(1), None);
        let other = publish_panic_source(&context, &module, &target, file(2), None);
        let unknown = publish_panic_source(&context, &module, &target, None, None);

        assert_eq!(first, again);
        assert_ne!(first, other);
        assert_ne!(first, unknown);
        assert_eq!(module.get_globals().count(), 3);
    }
}
