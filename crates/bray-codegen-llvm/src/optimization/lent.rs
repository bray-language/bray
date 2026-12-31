//! Tells LLVM which addresses a recursive function receives and doesn't keep.

use inkwell::attributes::{Attribute, AttributeLoc};
use inkwell::module::{Linkage, Module};
use inkwell::values::{BasicValueEnum, FunctionValue};

use super::storage::Uses;

/// Marks each address that a function receives and that nothing can use after the function returns, unless the caller
/// uses it.
///
/// LLVM's own pass finds these addresses, also for functions that call each other. It only gives up when a function
/// passes an address on to more than one call of itself, however often it runs. A sort that calls itself for both halves
/// of a list then loads the address of the elements again after each store.
///
/// A function that calls itself keeps an address only if some other use of the address does. So this takes an address for
/// one that isn't kept while it looks at the uses.
///
/// Like LLVM, this leaves out a function that another unit contains too. The program can use the copy of the other unit,
/// and an optimization may have removed a use of the address from only one of the copies.
pub(super) fn mark_lent_addresses(module: &Module<'_>) {
    let captures = Attribute::get_named_enum_kind_id("captures");
    let not_kept = module.get_context().create_enum_attribute(captures, 0);

    for function in module.get_functions().filter(|function| has_one_body(*function)) {
        for (parameter, index) in function.get_param_iter().zip(0..) {
            let location = AttributeLoc::Param(index);

            let BasicValueEnum::PointerValue(address) = parameter else {
                continue;
            };

            if function.get_enum_attribute(location, captures).is_some() {
                continue;
            }

            function.add_attribute(location, not_kept);

            if Uses::of(address).is_none() {
                function.remove_enum_attribute(location, captures);
            }
        }
    }
}

/// Whether every call of a function runs the body in this unit.
fn has_one_body(function: FunctionValue<'_>) -> bool {
    function.count_basic_blocks() > 0
        && matches!(function.get_linkage(), Linkage::External | Linkage::Internal | Linkage::Private)
}

#[cfg(test)]
mod tests {
    use inkwell::attributes::{Attribute, AttributeLoc};
    use inkwell::context::Context;

    use super::mark_lent_addresses;
    use crate::optimization::fixture;

    #[test]
    fn a_function_that_calls_itself_twice_does_not_keep_the_address() {
        assert!(lends("define void", "store i64 %count, ptr %value", "ret void"));
    }

    #[test]
    fn a_function_that_another_unit_contains_too_is_left_out() {
        assert!(!lends("define linkonce_odr void", "store i64 %count, ptr %value", "ret void"));

        assert!(!lends(
            "define available_externally void",
            "store i64 %count, ptr %value",
            "ret void"
        ));
    }

    #[test]
    fn a_compared_address_is_kept() {
        assert!(!lends("define i1", "%same = icmp eq ptr %value, @kept", "ret i1 %same"));
    }

    #[test]
    fn an_address_that_becomes_a_number_is_kept() {
        assert!(!lends("define i64", "%number = ptrtoint ptr %value to i64", "ret i64 %number"));
    }

    #[test]
    fn a_returned_address_is_kept() {
        assert!(!lends(
            "define ptr",
            "%part = getelementptr i8, ptr %value, i64 8",
            "ret ptr %part"
        ));
    }

    #[test]
    fn a_stored_address_is_kept() {
        assert!(!lends("define void", "store ptr %value, ptr @kept", "ret void"));
    }

    #[test]
    fn an_address_that_a_function_without_a_visible_body_receives_is_kept() {
        assert!(!lends("define void", "call void @unknown(ptr %value)", "ret void"));
    }

    #[test]
    fn an_address_of_a_volatile_access_is_kept() {
        assert!(!lends("define void", "store volatile i64 %count, ptr %value", "ret void"));
    }

    #[test]
    fn functions_that_call_each_other_keep_what_the_second_one_keeps() {
        let function = "
            define void @repeated(ptr %value, i64 %count) {
                call void @second(ptr %value, i64 %count)
                call void @second(ptr %value, i64 %count)
                ret void
            }
            define void @second(ptr %value, i64 %count) {
                call void @repeated(ptr %value, i64 %count)
                store ptr %value, ptr @kept
                ret void
            }";

        assert!(!is_lent(function));
    }

    /// Whether a function that calls itself twice and then does something with the address counts as not keeping it.
    fn lends(definition: &str, action: &str, end: &str) -> bool {
        let result = definition.rsplit(' ').next().expect("a definition names its result");

        is_lent(&format!(
            "{definition} @repeated(ptr %value, i64 %count) {{
                call {result} @repeated(ptr %value, i64 %count)
                call {result} @repeated(ptr %value, i64 %count)
                {action}
                {end}
            }}"
        ))
    }

    /// Whether the address that the function `repeated` receives counts as not kept.
    fn is_lent(functions: &str) -> bool {
        let context = Context::create();

        let module = fixture::module(
            &context,
            &format!(
                "@kept = global ptr null
                declare void @unknown(ptr)
                {functions}"
            ),
        );

        mark_lent_addresses(&module);

        module
            .get_function("repeated")
            .expect("the fixture defines the function")
            .get_enum_attribute(AttributeLoc::Param(0), Attribute::get_named_enum_kind_id("captures"))
            .is_some()
    }
}
