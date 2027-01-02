//! What the instructions that use an address do with it.

use inkwell::attributes::{Attribute, AttributeLoc};
use inkwell::types::BasicTypeEnum;
use inkwell::values::{AnyValueEnum, BasicValueUse, CallSiteValue, InstructionValue, PointerValue};

use super::arm::{called_function, int_operand, operand};

/// Returns the instruction that uses an address.
pub(super) fn user(address_use: BasicValueUse<'_>) -> Option<InstructionValue<'_>> {
    match address_use.get_user() {
        AnyValueEnum::ArrayValue(value) => value.as_instruction(),
        AnyValueEnum::IntValue(value) => value.as_instruction(),
        AnyValueEnum::FloatValue(value) => value.as_instruction(),
        AnyValueEnum::PhiValue(value) => Some(value.as_instruction()),
        AnyValueEnum::PointerValue(value) => value.as_instruction(),
        AnyValueEnum::StructValue(value) => value.as_instruction(),
        AnyValueEnum::VectorValue(value) => value.as_instruction(),
        AnyValueEnum::ScalableVectorValue(value) => value.as_instruction(),
        AnyValueEnum::InstructionValue(value) => Some(value),
        AnyValueEnum::FunctionValue(_) | AnyValueEnum::MetadataValue(_) => None,
    }
}

/// Returns by how many bytes an address calculation moves an address forward, if the program always moves it as far.
pub(super) fn constant_step(calculation: InstructionValue<'_>) -> Option<u64> {
    let element = calculation
        .get_gep_source_element_type()
        .expect("an address calculation has an element type");

    let counts_bytes = matches!(element, BasicTypeEnum::IntType(ty) if ty.get_bit_width() == 8);

    // Another index follows if the calculation selects a field.
    if !counts_bytes || calculation.get_num_operands() != 2 {
        return None;
    }

    int_operand(calculation, 1)?
        .get_sign_extended_constant()
        .and_then(|step| u64::try_from(step).ok())
}

/// Whether a call could keep an address that it receives, or passes it on in a way that says nothing about that.
pub(super) fn keeps(call: InstructionValue<'_>, address: PointerValue<'_>) -> bool {
    !always_promised(call, address, &["captures"], |attribute| attribute.get_enum_value() == 0)
}

/// Whether a call writes nothing through an address that it receives.
pub(super) fn only_reads(call: InstructionValue<'_>, address: PointerValue<'_>) -> bool {
    always_promised(call, address, &["readonly", "readnone"], |_| true)
}

/// Whether the call or its function has one of the named attributes for each parameter that receives an address, and
/// the attribute fits.
fn always_promised(
    call: InstructionValue<'_>,
    address: PointerValue<'_>,
    names: &[&str],
    fits: impl Fn(Attribute) -> bool,
) -> bool {
    let site = CallSiteValue::try_from(call).expect("a call is a call site");
    let function = called_function(call);

    (0..site.count_arguments())
        .filter(|index| operand(call, *index) == Some(address.into()))
        .map(AttributeLoc::Param)
        .all(|location| {
            names
                .iter()
                .map(|name| Attribute::get_named_enum_kind_id(name))
                .flat_map(|kind| {
                    [
                        site.get_enum_attribute(location, kind),
                        function.and_then(|function| function.get_enum_attribute(location, kind)),
                    ]
                })
                .flatten()
                .any(&fits)
        })
}

/// Whether a call writes memory from its first argument on and nothing before it.
pub(super) fn is_memory_write(call: InstructionValue<'_>) -> bool {
    intrinsic_starts_with(call, "llvm.mem")
}

pub(super) fn intrinsic_starts_with(call: InstructionValue<'_>, prefix: &str) -> bool {
    called_function(call).is_some_and(|function| function.get_name().to_bytes().starts_with(prefix.as_bytes()))
}
