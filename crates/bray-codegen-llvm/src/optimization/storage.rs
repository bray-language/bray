//! Tells LLVM which accesses can't reach the storage that a function has for itself.

use std::collections::HashMap;

use inkwell::context::ContextRef;
use inkwell::llvm_sys::core::{LLVMReplaceMDNodeOperandWith, LLVMValueAsMetadata};
use inkwell::module::Module;
use inkwell::values::{
    AsValueRef, BasicMetadataValueEnum, BasicValue, BasicValueEnum, FunctionValue, InstructionOpcode, InstructionValue,
    MetadataValue, PointerValue,
};

use super::arm::operand;
use super::outcome::{keeps, user};

/// Marks each access to storage that only its function can reach, and each access that goes elsewhere.
///
/// LLVM finds this out itself as long as it can follow an address to its origin. It gives up after a few places where
/// the program continues with one of two addresses, and unrolling a loop that grows a list leaves many of them. Then it
/// takes a list for storage that could overlap the result of a calculation, and calculates one number at a time.
pub(super) fn separate_storage(module: &Module<'_>) {
    let context = module.get_context();

    for function in module.get_functions() {
        let mut domain = None;
        let mut scopes = Vec::new();
        let mut owners = HashMap::new();

        for addresses in storages(function).filter_map(addresses) {
            let domain = *domain.get_or_insert_with(|| unique_node(context, None));
            let scope = unique_node(context, Some(domain)).into();

            scopes.push(scope);
            owners.extend(addresses.into_iter().map(|address| (address, scope)));
        }

        if !scopes.is_empty() {
            mark_accesses(context, function, &owners, &scopes);
        }
    }
}

/// Names the storage that each access goes to, or every storage that it can't go to.
fn mark_accesses<'context>(
    context: ContextRef<'context>,
    function: FunctionValue<'context>,
    owners: &HashMap<PointerValue<'context>, BasicMetadataValueEnum<'context>>,
    scopes: &[BasicMetadataValueEnum<'context>],
) {
    for block in function.get_basic_blocks() {
        for access in block.get_instructions() {
            let Some(address) = accessed_address(access) else {
                continue;
            };

            match owners.get(&address) {
                Some(scope) => add_scopes(context, access, "alias.scope", &[*scope]),
                None => add_scopes(context, access, "noalias", scopes),
            }
        }
    }
}

/// Returns the storage that a function takes when it starts.
fn storages<'context>(function: FunctionValue<'context>) -> impl Iterator<Item = PointerValue<'context>> {
    function
        .get_first_basic_block()
        .into_iter()
        .flat_map(|entry| entry.get_instructions())
        .filter(|instruction| instruction.get_opcode() == InstructionOpcode::Alloca)
        .map(|allocation| PointerValue::try_from(allocation).expect("an allocation gives an address"))
}

/// Returns all addresses in a storage, or `None` if one of them could get to a place where this doesn't find it.
///
/// Storage that the function never loads from or stores to gives nothing to mark, so this returns `None` for it too.
fn addresses(storage: PointerValue<'_>) -> Option<Vec<PointerValue<'_>>> {
    let mut addresses = vec![storage];
    let mut visited = 0;
    let mut is_accessed = false;

    while let Some(address) = addresses.get(visited).copied() {
        visited += 1;

        let mut next = address.get_first_use();

        while let Some(address_use) = next {
            next = address_use.get_next_use();

            let user = user(address_use)?;

            match user.get_opcode() {
                InstructionOpcode::GetElementPtr => addresses.push(PointerValue::try_from(user).ok()?),
                InstructionOpcode::Load => is_accessed = true,
                InstructionOpcode::Store if operand(user, 0) != Some(address.into()) => is_accessed = true,
                InstructionOpcode::Call if !keeps(user, address) => {}
                _ => return None,
            }
        }
    }

    is_accessed.then_some(addresses)
}

fn accessed_address(access: InstructionValue<'_>) -> Option<PointerValue<'_>> {
    let address = match access.get_opcode() {
        InstructionOpcode::Load => 0,
        InstructionOpcode::Store => 1,
        _ => return None,
    };

    match operand(access, address)? {
        BasicValueEnum::PointerValue(address) => Some(address),
        _ => None,
    }
}

/// Adds scopes to those that an access already names.
fn add_scopes<'context>(
    context: ContextRef<'context>,
    access: InstructionValue<'context>,
    kind: &str,
    scopes: &[BasicMetadataValueEnum<'context>],
) {
    let kind = context.get_kind_id(kind);

    let mut named = access
        .get_metadata(kind)
        .and_then(MetadataValue::get_node_values)
        .unwrap_or_default();

    named.extend_from_slice(scopes);

    access
        .set_metadata(context.metadata_node(&named), kind)
        .expect("an access can name scopes");
}

/// Creates a node that differs from every other one, also after LLVM copied the function into a caller.
///
/// LLVM only gives a copy a node of its own if the node refers to itself. The storage of a function that calls itself
/// would otherwise count as the storage of its caller.
#[expect(unsafe_code, reason = "Inkwell 0.11.0 can't change a node")]
fn unique_node<'context>(
    context: ContextRef<'context>,
    parent: Option<MetadataValue<'context>>,
) -> MetadataValue<'context> {
    let placeholder = context.metadata_string("bray.storage");
    let operands = [Some(placeholder), parent].into_iter().flatten().map(Into::into).collect::<Vec<_>>();
    let node = context.metadata_node(&operands);

    // SAFETY: The node belongs to the context and has a first operand. The reference to the node itself makes it
    // distinct, so no other user of an equal node can see the change.
    unsafe { LLVMReplaceMDNodeOperandWith(node.as_value_ref(), 0, LLVMValueAsMetadata(node.as_value_ref())) };

    node
}

#[cfg(test)]
mod tests {
    use inkwell::context::Context;
    use inkwell::values::{AnyValue, InstructionOpcode};

    use super::separate_storage;
    use crate::optimization::fixture;
    use crate::optimization::pipeline::instructions;

    #[test]
    fn storage_of_a_function_overlaps_nothing_that_others_lend() {
        assert_eq!(
            marks(
                "define double @last(ptr %values) {
                    %result = alloca [2 x double], align 8
                    %second = getelementptr i8, ptr %result, i64 8
                    %value = load double, ptr %values, align 8
                    store double %value, ptr %second, align 8
                    %last = load double, ptr %result, align 8
                    ret double %last
                }"
            ),
            ["noalias", "alias.scope", "alias.scope"]
        );
    }

    #[test]
    fn storage_with_a_kept_address_can_overlap_everything() {
        assert_eq!(
            marks(
                "declare void @keep(ptr)

                define double @last(ptr %values) {
                    %result = alloca double, align 8
                    call void @keep(ptr %result)
                    %value = load double, ptr %values, align 8
                    store double %value, ptr %result, align 8
                    ret double %value
                }"
            ),
            ["", ""]
        );
    }

    #[test]
    fn storage_with_a_stored_address_can_overlap_everything() {
        assert_eq!(
            marks(
                "define double @last(ptr %values) {
                    %result = alloca double, align 8
                    store ptr %result, ptr %values, align 8
                    %value = load double, ptr %values, align 8
                    ret double %value
                }"
            ),
            ["", ""]
        );
    }

    /// The inner call reads the storage of the outer one, at a place that LLVM doesn't know.
    #[test]
    fn a_function_that_calls_itself_keeps_the_storage_of_each_call_apart() {
        let context = Context::create();
        let module = fixture::module(
            &context,
            "define i64 @pass(ptr captures(none) %previous, i64 %index, i1 %again) {
                %own = alloca [4 x i64], align 8
                %place = getelementptr i64, ptr %previous, i64 %index
                %value = load i64, ptr %place, align 8
                %kept = getelementptr i64, ptr %own, i64 %value
                store i64 %value, ptr %kept, align 8
                br i1 %again, label %call, label %end
            call:
                %passed = call i64 @pass(ptr captures(none) %own, i64 %index, i1 false)
                ret i64 %passed
            end:
                ret i64 %value
            }

            define i64 @start(ptr captures(none) %values, i64 %index) {
                %passed = call i64 @pass(ptr captures(none) %values, i64 %index, i1 true)
                ret i64 %passed
            }",
        );

        separate_storage(&module);

        fixture::machine()
            .run_passes(&module, "verify,cgscc(inline),function(simplifycfg,gvn,dse)")
            .expect("the marks are valid");

        let start = module.get_function("start").expect("the fixture has the function");

        let stores = instructions(start)
            .filter(|instruction| instruction.get_opcode() == InstructionOpcode::Store)
            .count();

        assert_eq!(stores, 1, "{}", start.print_to_string());
    }

    /// Returns what each access to memory of the functions says about its storage.
    fn marks(functions: &str) -> Vec<String> {
        let context = Context::create();
        let module = fixture::module(&context, functions);

        separate_storage(&module);

        let kinds = ["alias.scope", "noalias"];

        module
            .get_functions()
            .flat_map(instructions)
            .filter(|instruction| super::accessed_address(*instruction).is_some())
            .map(|access| {
                kinds
                    .into_iter()
                    .filter(|kind| access.get_metadata(context.get_kind_id(kind)).is_some())
                    .collect()
            })
            .collect()
    }
}
