//! Takes a product from the check whether it overflows.

use std::collections::HashMap;
use std::iter::successors;

use bray_codegen::CodegenFailure;
use inkwell::basic_block::BasicBlock;
use inkwell::module::Module;
use inkwell::values::{CallSiteValue, FunctionValue, InstructionOpcode, InstructionValue, IntValue};

use super::arm::{called_function, int_operand};
use super::choice::Predecessors;
use crate::translation::llvm;

/// The operations of LLVM that return a product and whether it overflows.
const CHECKED_PRODUCTS: [&str; 2] = ["llvm.umul.with.overflow", "llvm.smul.with.overflow"];

/// How many blocks the multiplication can be behind its check. The next block has it, unless the check has two parts.
/// The program multiplies twice where this misses one.
const DISTANCE: usize = 3;

/// Removes the multiplication behind each check that already multiplied the same values.
///
/// LLVM combines the two only for additions and subtractions.
pub(super) fn multiply_once(module: &Module<'_>) -> Result<(), CodegenFailure> {
    for function in module.get_functions() {
        let checks = checked_products(function);

        if checks.is_empty() {
            continue;
        }

        let predecessors = Predecessors::of(function);

        for block in function.get_basic_blocks() {
            for multiplication in block.get_instructions() {
                if let Some(check) = check_before(multiplication, block, &checks, &predecessors) {
                    take_product(module, multiplication, check)?;
                }
            }
        }
    }

    Ok(())
}

/// The checks of a function by the values that they multiply.
type Checks<'context> = HashMap<[IntValue<'context>; 2], Vec<InstructionValue<'context>>>;

fn checked_products(function: FunctionValue<'_>) -> Checks<'_> {
    let mut checks = Checks::new();

    for instruction in function.get_basic_block_iter().flat_map(|block| block.get_instructions()) {
        let is_check = called_function(instruction).is_some_and(|callee| {
            let name = callee.get_name().to_string_lossy();

            CHECKED_PRODUCTS.iter().any(|product| name.starts_with(product))
        });

        if is_check && let Some(factors) = factors(instruction) {
            checks.entry(factors).or_default().push(instruction);
        }
    }

    checks
}

fn factors(multiplication: InstructionValue<'_>) -> Option<[IntValue<'_>; 2]> {
    Some([
        int_operand(multiplication, 0)?,
        int_operand(multiplication, 1)?,
    ])
}

/// Returns the check of a multiplication if the program always runs it before.
fn check_before<'context>(
    multiplication: InstructionValue<'context>,
    block: BasicBlock<'context>,
    checks: &Checks<'context>,
    predecessors: &Predecessors<'context>,
) -> Option<InstructionValue<'context>> {
    if multiplication.get_opcode() != InstructionOpcode::Mul {
        return None;
    }

    let candidates = checks.get(&factors(multiplication)?)?;

    let mut earlier = successors(Some(block), |block| match predecessors.leading_to(*block) {
        [source] => Some(*source),
        _ => None,
    })
    .skip(1)
    .take(DISTANCE);

    earlier.find_map(|block| candidates.iter().copied().find(|check| check.get_parent() == Some(block)))
}

fn take_product<'context>(
    module: &Module<'context>,
    multiplication: InstructionValue<'context>,
    check: InstructionValue<'context>,
) -> Result<(), CodegenFailure> {
    let builder = module.get_context().create_builder();

    builder.position_before(&multiplication);

    let checked = CallSiteValue::try_from(check)
        .expect("the check is a call")
        .try_as_basic_value()
        .unwrap_basic()
        .into_struct_value();

    let product = llvm(builder.build_extract_value(checked, 0, "product"))?.into_int_value();

    let previous = IntValue::try_from(multiplication).expect("a multiplication of integers returns an integer");

    previous.replace_all_uses_with(product);
    multiplication.erase_from_basic_block();

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::multiply_once;
    use crate::optimization::fixture;

    /// Returns how many instructions multiply after the rewrite.
    fn multiplications(function: &str) -> usize {
        fixture::rewritten(function, multiply_once)
            .iter()
            .filter(|instruction| instruction.contains(" mul ") || instruction.contains("umul"))
            .count()
    }

    #[test]
    fn a_checked_multiplication_multiplies_once() {
        assert_eq!(
            multiplications(
                "declare { i64, i1 } @llvm.umul.with.overflow.i64(i64, i64)
                define i64 @area(i64 %width, i64 %height) {
                    %checked = call { i64, i1 } @llvm.umul.with.overflow.i64(i64 %width, i64 %height)
                    %overflows = extractvalue { i64, i1 } %checked, 1
                    br i1 %overflows, label %fails, label %continues
                continues:
                    %product = mul i64 %width, %height
                    ret i64 %product
                fails:
                    call void @fail()
                    unreachable
                }"
            ),
            1
        );
    }

    #[test]
    fn a_multiplication_that_runs_without_the_check_stays() {
        assert_eq!(
            multiplications(
                "declare { i64, i1 } @llvm.umul.with.overflow.i64(i64, i64)
                define i64 @area(i64 %width, i64 %height, i1 %is_checked) {
                    br i1 %is_checked, label %checks, label %continues
                checks:
                    %checked = call { i64, i1 } @llvm.umul.with.overflow.i64(i64 %width, i64 %height)
                    %overflows = extractvalue { i64, i1 } %checked, 1
                    br i1 %overflows, label %fails, label %continues
                continues:
                    %product = mul i64 %width, %height
                    ret i64 %product
                fails:
                    call void @fail()
                    unreachable
                }"
            ),
            2
        );
    }
}
