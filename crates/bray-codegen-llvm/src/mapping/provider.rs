use inkwell::module::Module;
use inkwell::values::GlobalValue;

use super::LlvmTypeMappings;

/// Archives resolve this reference to the final consumer's descriptor at link time.
/// Known resident final images need neither a root nor a descriptor lookup.
pub(crate) fn descriptor<'context>(
    module: &Module<'context>,
    types: &LlvmTypeMappings<'context, '_>,
) -> Option<GlobalValue<'context>> {
    let host = types.mappings().product_host()?;

    host.requires_provider_reference().then(|| {
        module
            .get_global(host.descriptor_symbol().as_str())
            .expect("provider-dependent code requires its final-consumer descriptor")
    })
}
