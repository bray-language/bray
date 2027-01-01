use crate::test_support::{lowered_mir, source_function_lowering};
use crate::{assert_grows, assert_grows_with_the_program, repeated};

const STEP: &str = "func step(pos n: u32) -> u32 { return n ^ 1; }";
const LOOK: &str = "func look(pos n: &u32) -> u32 { return n.*; }";

/// Returns a module with some declarations and a function `run` with the given statements.
fn body(declarations: &str, statements: &str) -> String {
    format!(
        "module app;\n\n{declarations}\n\nfunc run(pos given: u32) -> u32\n{{\n    let mut n = given;\n{statements}\n    return n;\n}}\n\nfunc main() {{}}\n"
    )
}

#[test]
fn calls() {
    assert_grows_with_the_program(1000, |size| body(STEP, &repeated(size, |_| "    n = step(n);".to_owned())));
}

#[test]
fn local_variables() {
    assert_grows_with_the_program(1000, |size| {
        let variables = repeated(size, |index| format!("    let a{} = step(a{index});", index + 1));

        body(STEP, &format!("    let a0 = n;\n{variables}\n    n = n ^ a{size};"))
    });
}

#[test]
fn borrows_of_one_variable() {
    assert_grows_with_the_program(500, |size| {
        body(
            LOOK,
            &repeated(size, |index| format!("    let b{index} = &n;\n    _ = look(b{index});")),
        )
    });
}

#[test]
fn borrows_that_live_at_the_same_time() {
    assert_grows_with_the_program(500, |size| {
        let borrows = repeated(size, |index| format!("    let b{index} = &n;"));
        let uses = repeated(size, |index| format!("    _ = look(b{index});"));

        body(LOOK, &format!("{borrows}\n{uses}"))
    });
}

#[test]
fn branches() {
    assert_grows_with_the_program(500, |size| {
        body(
            "",
            &repeated(size, |index| format!("    if given == {index} {{ n = n ^ {index}; }}")),
        )
    });
}

#[test]
fn loops() {
    assert_grows_with_the_program(250, |size| {
        body("", &repeated(size, |_| "    for i in 0..given { n = n ^ i; }".to_owned()))
    });
}

#[test]
fn additions_that_can_overflow() {
    let additions = |size| {
        repeated(size, |index| {
            format!("    let a{index} = step(given);\n    n = n ^ (a{index} + {index});")
        })
    };

    // A check only reports what is wrong. Which additions can't overflow matters to the code.
    assert_grows(
        250,
        |size| body(STEP, &additions(size)),
        |compilation| {
            lowered_mir(&source_function_lowering(compilation, "run"));
        },
    );
}

#[test]
fn arguments_of_one_call() {
    assert_grows_with_the_program(500, |size| {
        let parameters = (0..size)
            .map(|index| format!("pos p{index}: u32"))
            .collect::<Vec<_>>()
            .join(", ");

        let uses = repeated(size, |index| format!("    sum = sum ^ p{index};"));
        let arguments = (0..size).map(|index| index.to_string()).collect::<Vec<_>>().join(", ");

        body(
            &format!("func wide({parameters}) -> u32\n{{\n    let mut sum: u32 = 0;\n{uses}\n    return sum;\n}}"),
            &format!("    n = n ^ wide({arguments});"),
        )
    });
}

#[test]
fn cases_of_a_match() {
    assert_grows_with_the_program(1000, |size| {
        let variants = repeated(size, |index| format!("    V{index};"));
        let cases = repeated(size, |index| format!("        case V{index} {{ return {index}; }}"));

        format!(
            "module app;\n\nunion Kind\n{{\n{variants}\n}}\n\nfunc number(pos kind: &Kind) -> u32\n{{\n    match kind.*\n    {{\n{cases}\n    }}\n}}\n\nfunc main() {{}}\n"
        )
    });
}
