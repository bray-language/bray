//! Stores and loads Boolean values as whole bytes.

use bray_codegen::CodegenFailure;
use inkwell::builder::Builder;
use inkwell::module::Module;
use inkwell::values::{InstructionOpcode, InstructionValue, IntValue};

use super::arm::int_operand;
use crate::translation::llvm;

/// What an instruction that accesses memory can state about the storage it doesn't share with others.
const ALIASING: [&str; 2] = ["alias.scope", "noalias"];

/// Gives each Boolean value in memory the size of the byte that it takes there.
///
/// A copy of a value moves whole bytes. LLVM doesn't take a Boolean value from a single bit that the program stored, or
/// the other way around. So whether a nullable value is present went through memory in each round of a loop.
pub(super) fn access_whole_bytes(module: &Module<'_>) -> Result<(), CodegenFailure> {
    let context = module.get_context();
    let builder = context.create_builder();

    for function in module.get_functions() {
        for block in function.get_basic_blocks() {
            for access in block.get_instructions() {
                match access.get_opcode() {
                    InstructionOpcode::Store => store_byte(&builder, access)?,
                    InstructionOpcode::Load => load_byte(&builder, access)?,
                    _ => {}
                }
            }
        }
    }

    Ok(())
}

fn store_byte<'context>(
    builder: &Builder<'context>,
    store: InstructionValue<'context>,
) -> Result<(), CodegenFailure> {
    let Some(value) = int_operand(store, 0).filter(|value| is_boolean(*value)) else {
        return Ok(());
    };

    builder.position_before(&store);

    let byte_type = value.get_type().get_context().i8_type();
    let byte = llvm(builder.build_int_z_extend(value, byte_type, "boolean.byte"))?;

    assert!(store.set_operand(0, byte), "a store has the value that it stores first");

    Ok(())
}

fn load_byte<'context>(builder: &Builder<'context>, load: InstructionValue<'context>) -> Result<(), CodegenFailure> {
    let Some(value) = IntValue::try_from(load).ok().filter(|value| is_boolean(*value)) else {
        return Ok(());
    };

    let address = load
        .get_operand(0)
        .and_then(inkwell::values::Operand::value)
        .expect("a load has an address")
        .into_pointer_value();

    let context = value.get_type().get_context();

    builder.position_before(&load);

    let byte = llvm(builder.build_load(context.i8_type(), address, "boolean.byte"))?.into_int_value();
    let access = byte.as_instruction().expect("a load is an instruction");

    let alignment = load.get_alignment().expect("a load has an alignment");
    let is_volatile = load.get_volatile().expect("a load says whether it is volatile");

    access.set_alignment(alignment).expect("a byte can have any alignment");
    access.set_volatile(is_volatile).expect("a load can be volatile");

    for kind in ALIASING.map(|name| context.get_kind_id(name)) {
        if let Some(aliasing) = load.get_metadata(kind) {
            access
                .set_metadata(aliasing, kind)
                .expect("metadata of one load fits another one");
        }
    }

    value.replace_all_uses_with(llvm(builder.build_int_truncate(byte, value.get_type(), "boolean"))?);
    load.erase_from_basic_block();

    Ok(())
}

fn is_boolean(value: IntValue<'_>) -> bool {
    value.get_type().get_bit_width() == 1
}

#[cfg(test)]
mod tests {
    use super::access_whole_bytes;
    use crate::optimization::fixture;

    #[test]
    fn a_boolean_value_takes_a_whole_byte_in_memory() {
        let accesses = fixture::rewritten(
            "define i1 @exchange(ptr %flag, i1 %value) {
                %previous = load i1, ptr %flag, align 1, !noalias !0
                store i1 %value, ptr %flag, align 1, !alias.scope !0
                ret i1 %previous
            }

            !0 = !{!1}
            !1 = distinct !{!1, !2}
            !2 = distinct !{!2}",
            access_whole_bytes,
        );

        let accesses = accesses.iter().map(String::as_str).collect::<Vec<_>>();

        assert_eq!(
            accesses,
            [
                "%boolean.byte = load i8, ptr %flag, align 1, !noalias !0",
                "%boolean = trunc i8 %boolean.byte to i1",
                "%boolean.byte1 = zext i1 %value to i8",
                "store i8 %boolean.byte1, ptr %flag, align 1, !alias.scope !0",
                "ret i1 %boolean",
            ]
        );
    }
}
