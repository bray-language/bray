use std::hash::Hasher as _;

use bray_base::{NonEmptySharedStr, StableDigestHasher, lowercase_hex};
use bray_runtime_interface::NATIVE_PANIC_SOURCE_FIELDS;
use inkwell::AddressSpace;
use inkwell::context::Context;
use inkwell::module::Module;
use inkwell::values::{GlobalValue, PointerValue};

use super::core::panic_field_type;

/// Publishes the constant that all panics of a source file pass to the runtime.
///
/// Every place that can panic passes its address, which takes far less code than the name itself.
pub(crate) fn publish_panic_source<'context>(
    context: &'context Context,
    module: &Module<'context>,
    target: &bray_codegen::CodegenTarget,
    file: Option<&NonEmptySharedStr>,
    provider: Option<GlobalValue<'context>>,
) -> PointerValue<'context> {
    let name = file.map_or("", NonEmptySharedStr::as_str);
    let mut hasher = StableDigestHasher::new();

    hasher.write(b"bray.panic.source\0");
    hasher.write_usize(name.len());
    hasher.write(name.as_bytes());

    if let Some(provider) = provider {
        hasher.write(provider.get_name().to_bytes());
    }

    let symbol = format!("bray.constant.source.{}", lowercase_hex(&hasher.finalize()));
    let null = context.ptr_type(AddressSpace::default()).const_null();

    let text = match file {
        Some(_) => crate::translation::publish_shared_constant(
            module,
            target,
            &format!("{}.data", crate::translation::string_constant_name(name)),
            context.const_string(name.as_bytes(), false).into(),
        )
        .as_pointer_value(),
        None => null,
    };

    let provider = provider.map_or(null, |provider| provider.as_pointer_value());
    let usize = super::pointer_integer_type(context, target);
    let length = usize.const_int(name.len() as u64, false);

    let fields = [
        text.into(),
        usize.const_zero().into(),
        length.into(),
        provider.into(),
    ];

    let ty = context.struct_type(&NATIVE_PANIC_SOURCE_FIELDS.map(|field| panic_field_type(context, field)), false);

    crate::translation::publish_shared_constant(module, target, &symbol, ty.const_named_struct(&fields).into())
        .as_pointer_value()
}

#[cfg(test)]
mod tests {
    use bray_base::NonEmptySharedStr;
    use inkwell::context::Context;

    use super::publish_panic_source;

    #[test]
    fn panics_of_one_source_file_share_a_constant() {
        let context = Context::create();
        let module = context.create_module("panic-source");
        let target = bray_codegen::CodegenTarget::for_native(bray_target::NativeTarget::X86_64LinuxGnu);

        let file = |name| NonEmptySharedStr::try_new(name).expect("the file must have a name");
        let publish = |name| publish_panic_source(&context, &module, &target, Some(&file(name)), None);

        let first = publish("src/main.bray");
        let again = publish("src/main.bray");
        let other = publish("src/text.bray");
        let unknown = publish_panic_source(&context, &module, &target, None, None);

        assert_eq!(first, again);
        assert_ne!(first, other);
        assert_ne!(first, unknown);

        // Each name has one constant of its own.
        assert_eq!(module.get_globals().count(), 5);
    }
}
