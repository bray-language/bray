use crate::{assert_grows_with_the_program, repeated};

/// Checks a function that the compiler has to prove complete, so that it looks at the range of every result.
fn assert_proofs_grow(size: usize, statement: impl Fn(usize) -> String) {
    assert_grows_with_the_program(size, |size| {
        format!(
            "module app;\n\nconst func run(pos n: u32) -> u32\n    requires(n < 1000)\n{{\n{}\n    return n;\n}}\n\nfunc main() {{}}\n",
            repeated(size, &statement)
        )
    });
}

#[test]
fn products() {
    assert_proofs_grow(100, |index| format!("    _ = n * {index};"));
}

#[test]
fn quotients_with_one_divisor() {
    assert_proofs_grow(100, |index| format!("    _ = n * {index} / 2;"));
}

#[test]
fn quotients_of_sums_with_one_term() {
    // Each sum is larger than another one by the divisor, so the facts about all quotients belong together.
    assert_proofs_grow(100, |index| format!("    _ = (n + {index}) / 2;"));
}

#[test]
fn quotients_of_variables() {
    assert_proofs_grow(100, |index| {
        format!("    let a{index} = n * {index};\n    let b{index} = a{index} / 2;\n    _ = b{index} / 2;")
    });
}
