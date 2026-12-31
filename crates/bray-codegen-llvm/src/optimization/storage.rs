//! Tells LLVM which accesses can't reach the storage that a function has for itself.

use std::collections::HashMap;

use inkwell::context::ContextRef;
use inkwell::llvm_sys::core::{LLVMReplaceMDNodeOperandWith, LLVMValueAsMetadata};
use inkwell::module::Module;
use inkwell::values::{
    AsValueRef, BasicMetadataValueEnum, BasicValue, BasicValueEnum, CallSiteValue, FunctionValue, InstructionOpcode,
    InstructionValue, MetadataValue, PointerValue,
};

use super::arm::operand;
use super::outcome::{constant_step, intrinsic_starts_with, keeps, user};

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

        for uses in storages(function).filter_map(Uses::of).filter(|uses| uses.is_accessed) {
            let domain = *domain.get_or_insert_with(|| unique_node(context, None));
            let scope = unique_node(context, Some(domain)).into();

            scopes.push(scope);
            owners.extend(uses.addresses.into_iter().map(|address| (address.pointer, scope)));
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
pub(super) fn storages<'context>(function: FunctionValue<'context>) -> impl Iterator<Item = PointerValue<'context>> {
    function
        .get_first_basic_block()
        .into_iter()
        .flat_map(|entry| entry.get_instructions())
        .filter(|instruction| instruction.get_opcode() == InstructionOpcode::Alloca)
        .map(|allocation| PointerValue::try_from(allocation).expect("an allocation gives an address"))
}

/// What a function does with a storage of its own.
pub(super) struct Uses<'context> {
    pub(super) addresses: Vec<Address<'context>>,
    /// The calls that receive an address, together with the index of the argument.
    pub(super) calls: Vec<(InstructionValue<'context>, u32, Address<'context>)>,
    /// Whether the function loads from the storage or stores to it.
    is_accessed: bool,
}

/// An address in a storage.
#[derive(Clone, Copy)]
pub(super) struct Address<'context> {
    pub(super) pointer: PointerValue<'context>,
    /// By how many bytes the address is behind the start of the storage, if it always is.
    pub(super) offset: Option<u64>,
}

impl<'context> Uses<'context> {
    /// Returns all uses of a storage, or `None` if one of its addresses could get to a place where this doesn't find it.
    pub(super) fn of(storage: PointerValue<'context>) -> Option<Self> {
        let mut uses = Self {
            addresses: vec![Address { pointer: storage, offset: Some(0) }],
            calls: Vec::new(),
            is_accessed: false,
        };

        let mut visited = 0;

        while let Some(address) = uses.addresses.get(visited).copied() {
            visited += 1;

            let mut next = address.pointer.get_first_use();

            while let Some(address_use) = next {
                next = address_use.get_next_use();
                uses.add(address, user(address_use)?)?;
            }
        }

        Some(uses)
    }

    fn add(&mut self, address: Address<'context>, user: InstructionValue<'context>) -> Option<()> {
        match user.get_opcode() {
            InstructionOpcode::GetElementPtr => {
                let offset = address.offset.zip(constant_step(user));

                self.addresses.push(Address {
                    pointer: PointerValue::try_from(user).ok()?,
                    offset: offset.and_then(|(offset, step)| offset.checked_add(step)),
                });
            }
            // A volatile access shows the address to whatever observes it.
            InstructionOpcode::Load | InstructionOpcode::Store if user.get_volatile() != Ok(false) => return None,
            InstructionOpcode::Load => self.is_accessed = true,
            InstructionOpcode::Store if operand(user, 0) != Some(address.pointer.into()) => self.is_accessed = true,
            InstructionOpcode::Call if !keeps(user, address.pointer) => {
                if !is_memory_intrinsic(user) {
                    let site = CallSiteValue::try_from(user).expect("a call is a call site");

                    self.calls.extend(
                        (0..site.count_arguments())
                            .filter(|index| operand(user, *index) == Some(address.pointer.into()))
                            .map(|index| (user, index, address)),
                    );
                }
            }
            _ => return None,
        }

        Some(())
    }
}

/// Whether a call only copies or fills memory, or says how long the program needs it.
fn is_memory_intrinsic(call: InstructionValue<'_>) -> bool {
    ["llvm.mem", "llvm.lifetime."]
        .into_iter()
        .any(|prefix| intrinsic_starts_with(call, prefix))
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

    let operands = [Some(placeholder), parent]
        .into_iter()
        .flatten()
        .map(Into::into)
        .collect::<Vec<_>>();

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
