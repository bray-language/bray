use crate::mapping::{LlvmDebugInfo, LlvmTypeMappings};
use crate::native::frame_operation_function;
use crate::translation::unit::{UnitTranslator, pointer_value};
use bray_codegen::{
    CodegenFailure, CodegenInstance, CodegenParameterMapping, CodegenRequest, CodegenResultMapping, CodegenSymbolKey,
};
use bray_ir::MirStorageKind;
use bray_runtime_interface::ProtectedFrameOperation;
use inkwell::AddressSpace;
use inkwell::context::Context;
use inkwell::module::Module;
use inkwell::types::StructType;
use inkwell::values::{BasicValueEnum, FunctionValue, PointerValue};

use super::cleanup::translate_action_callbacks;
use super::layout::FrameLayout;

pub(crate) fn translate_protected_instance<'context, 'request>(
    context: &'context Context,
    module: &Module<'context>,
    request: CodegenRequest<'request>,
    instance: &'request CodegenInstance,
    types: &mut LlvmTypeMappings<'context, 'request>,
    debug: Option<&LlvmDebugInfo<'context>>,
) -> Result<(), CodegenFailure> {
    let descriptor = instance
        .mir()
        .frame_descriptor()
        .expect("protected-frame translation requires an established mapping or value");

    let storage = request
        .mappings()
        .symbol(&CodegenSymbolKey::CleanupStorage(instance.key().clone()))
        .expect("protected frame must publish its cleanup storage descriptor");

    let layout = FrameLayout::new(storage.name().as_str(), instance, types)?;
    let context_type = layout.context_type();

    let value = crate::mapping::cleanup::descriptor_value(
        context,
        request.target(),
        types.target_data().get_store_size(&context_type),
        types.target_data().get_abi_alignment(&context_type),
    );

    module
        .get_global(storage.name().as_str())
        .expect("cleanup descriptor must have been declared")
        .set_initializer(&value);

    crate::mapping::frame::initialize_factory(context, module, request.mappings(), instance.key());

    let activation = super::description::declare(module, request, instance, context_type, types)?;

    translate_constructor(module, request, instance, &layout, activation.as_pointer_value(), types)?;

    super::description::translate_state_callback(context, module, request, instance, context_type)?;
    translate_cancellation_entry(module, request, instance, context_type, types)?;
    translate_action_callbacks(module, request, instance, context_type, types)?;

    let resume = frame_operation_function(module, request, instance, ProtectedFrameOperation::Resume);

    let source = instance
        .mir()
        .blocks()
        .first()
        .map(bray_ir::MirBlock::source)
        .expect("protected-frame translation requires an established mapping or value");

    let debug_scope = debug.and_then(|debug| {
        let linkage_name = resume.get_name().to_str().ok()?;

        debug.attach_function(resume, "frame.resume", linkage_name, source)
    });

    UnitTranslator::for_frame_operation(
        context,
        module,
        request,
        instance,
        resume,
        &layout,
        ProtectedFrameOperation::Resume,
        types,
        debug,
        debug_scope,
    )?
    .translate()?;

    let broadcast = frame_operation_function(module, request, instance, ProtectedFrameOperation::TaskBroadcast);

    UnitTranslator::for_frame_operation(
        context,
        module,
        request,
        instance,
        broadcast,
        &layout,
        ProtectedFrameOperation::TaskBroadcast,
        types,
        None,
        None,
    )?
    .translate()?;

    if descriptor.states().is_empty() {
        panic!("protected-frame translation violated an established compiler contract");
    }

    Ok(())
}

fn translate_constructor<'context>(
    module: &Module<'context>,
    request: CodegenRequest<'_>,
    instance: &CodegenInstance,
    layout: &FrameLayout<'context>,
    activation: PointerValue<'context>,
    types: &mut LlvmTypeMappings<'context, '_>,
) -> Result<(), CodegenFailure> {
    let symbol = request
        .mappings()
        .instance_symbol(instance.key())
        .expect("protected-frame translation requires an established mapping or value");

    let function = module
        .get_function(symbol.name().as_str())
        .expect("protected-frame translation requires an established mapping or value");

    let context = types.context();
    let builder = context.create_builder();
    let block = context.append_basic_block(function, "frame.create");

    builder.position_at_end(block);

    assert!(
        symbol.signature().takes_frame_storage(),
        "{:?} creates a frame, so its caller passes the storage",
        instance.key().template()
    );

    let claim = function
        .get_last_param()
        .and_then(pointer_value)
        .expect("the last parameter of a constructor is the storage of its frame");

    let storage = super::storage::initialize(request, layout, claim, activation, &builder, types)?;

    initialize_parameters(&builder, function, symbol.signature(), instance, layout, storage, types)?;

    // A future consists of two addresses, which are also what its registers hold.
    let pointer = context.ptr_type(AddressSpace::default()).into();
    let result_type = context.struct_type(&[pointer, pointer], false);

    let inactive = result_type.const_zero();

    let inactive = builder
        .build_insert_value(inactive, storage, 0, "frame.inactive.context")
        .map_err(CodegenFailure::backend_library)?
        .into_struct_value();

    let inactive = builder
        .build_insert_value(inactive, activation, 1, "frame.inactive.descriptor")
        .map_err(CodegenFailure::backend_library)?
        .into_struct_value();

    match symbol.signature().result() {
        CodegenResultMapping::Direct { .. } => {
            builder.build_return(Some(&inactive)).map_err(CodegenFailure::backend_library)?;
        }
        CodegenResultMapping::Indirect { .. } => {
            let destination = function
                .get_first_param()
                .and_then(pointer_value)
                .expect("protected-frame translation requires an established mapping or value");

            builder
                .build_store(destination, inactive)
                .map_err(CodegenFailure::backend_library)?;

            builder.build_return(None).map_err(CodegenFailure::backend_library)?;
        }
        CodegenResultMapping::Void => {
            panic!("protected-frame translation violated an established compiler contract");
        }
    }

    Ok(())
}

fn initialize_parameters(
    builder: &inkwell::builder::Builder<'_>,
    function: FunctionValue<'_>,
    signature: &bray_codegen::CodegenCallableSignature,
    instance: &CodegenInstance,
    layout: &FrameLayout<'_>,
    context: PointerValue<'_>,
    types: &mut LlvmTypeMappings<'_, '_>,
) -> Result<(), CodegenFailure> {
    let storages = instance
        .mir()
        .storages_with_ids()
        .filter_map(|(id, storage)| match storage.kind() {
            MirStorageKind::Parameter(position) => Some((position, id)),
            _ => None,
        })
        .collect::<std::collections::BTreeMap<_, _>>();

    let mut parameter_index = u32::from(matches!(signature.result(), CodegenResultMapping::Indirect { .. }));

    for (position, mapping) in signature.parameters().iter().enumerate() {
        let storage = u32::try_from(position)
            .ok()
            .and_then(|position| storages.get(&position).copied());

        if matches!(mapping, CodegenParameterMapping::Ignore) {
            continue;
        }

        let first = parameter_index;

        parameter_index += mapping.machine_value_count() as u32;

        let value = |index| {
            function
                .get_nth_param(first + index)
                .expect("protected-frame constructor has every mapped machine parameter")
        };

        // The body never reads a parameter that has no field.
        let Some(field) = storage.and_then(|storage| layout.field(storage)) else {
            continue;
        };

        let destination = builder
            .build_struct_gep(layout.context_type(), context, field, "frame.parameter")
            .map_err(CodegenFailure::backend_library)?;

        match mapping {
            CodegenParameterMapping::Ignore => unreachable!(),
            CodegenParameterMapping::Direct { coercion: Some(coercion), .. } => {
                for (index, piece) in (0..).zip(coercion.pieces()) {
                    let offset = types.context().i64_type().const_int(piece.offset_bytes, false);

                    let destination = crate::pointer::build_offset_pointer(
                        types.context(),
                        builder,
                        destination,
                        offset,
                        "frame.parameter.piece",
                    )
                    .map_err(CodegenFailure::backend_library)?;

                    builder
                        .build_store(destination, value(index))
                        .map_err(CodegenFailure::backend_library)?
                        .set_alignment(1)
                        .unwrap_or_else(|report| panic!("a piece store accepts byte alignment: {report}"));
                }
            }
            CodegenParameterMapping::Direct { coercion: None, .. } => {
                builder
                    .build_store(destination, value(0))
                    .map_err(CodegenFailure::backend_library)?;
            }
            CodegenParameterMapping::Indirect { pointee, .. } => {
                let source = pointer_value(value(0)).expect("indirect frame parameter is an address");
                let mapped = types.map(*pointee)?;
                let size = types.target_data().get_store_size(&mapped);
                let size = types.context().i64_type().const_int(size, false);

                builder
                    .build_memcpy(destination, 1, source, 1, size)
                    .map_err(CodegenFailure::backend_library)?;
            }
        }
    }

    Ok(())
}

fn translate_cancellation_entry<'context>(
    module: &Module<'context>,
    request: CodegenRequest<'_>,
    instance: &CodegenInstance,
    context_type: StructType<'context>,
    types: &LlvmTypeMappings<'context, '_>,
) -> Result<(), CodegenFailure> {
    let function = frame_operation_function(module, request, instance, ProtectedFrameOperation::CancellationEntry);

    let resume = frame_operation_function(module, request, instance, ProtectedFrameOperation::Resume);

    let builder = types.context().create_builder();

    let block = types.context().append_basic_block(function, "frame.cancel");

    builder.position_at_end(block);

    let parameter = crate::native::FRAME_PARAMETER;

    let context = integer_pointer(&builder, function, parameter, types)?;

    let requested = builder
        .build_struct_gep(
            context_type,
            context,
            super::support::FRAME_CANCELLATION_FIELD,
            "frame.cancellation.pointer",
        )
        .map_err(CodegenFailure::backend_library)?;

    builder
        .build_store(requested, types.context().i8_type().const_int(1, false))
        .map_err(CodegenFailure::backend_library)?;

    call_frame_operation(&builder, function, resume)?;

    builder.build_return(None).map_err(CodegenFailure::backend_library)?;

    Ok(())
}

/// Calls an operation of the same frame, which writes the progress for its caller.
pub(super) fn call_frame_operation<'context>(
    builder: &inkwell::builder::Builder<'context>,
    caller: FunctionValue<'context>,
    operation: FunctionValue<'context>,
) -> Result<(), CodegenFailure> {
    let [progress, frame] = [0, 1].map(|index| {
        caller
            .get_nth_param(index)
            .expect("the first parameters of a frame operation are its progress and its frame")
            .into()
    });

    builder
        .build_call(operation, &[progress, frame], "")
        .map_err(CodegenFailure::backend_library)?;

    Ok(())
}

pub(super) fn integer_pointer<'context>(
    builder: &inkwell::builder::Builder<'context>,
    function: FunctionValue<'context>,
    index: u32,
    types: &LlvmTypeMappings<'context, '_>,
) -> Result<PointerValue<'context>, CodegenFailure> {
    let integer = function
        .get_nth_param(index)
        .and_then(|value| match value {
            BasicValueEnum::IntValue(value) => Some(value),
            _ => None,
        })
        .expect("protected-frame translation requires an established mapping or value");

    builder
        .build_int_to_ptr(integer, types.context().ptr_type(AddressSpace::default()), "frame.pointer")
        .map_err(CodegenFailure::backend_library)
}
