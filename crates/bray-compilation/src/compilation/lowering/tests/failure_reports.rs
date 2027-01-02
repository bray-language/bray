use crate::test_support::{compilation, source_function_body_key};

use super::support::{lowered_mir, reported_messages};

fn messages(declarations: &str, body: &str) -> Vec<String> {
    let source = format!(
        r#"
        module app;

        {declarations}

        func selected(pos left: u8, pos right: u8, pos signed: i32, pos other: i32, pos values: &[i32], pos index: usize)
        {{
            {body}
        }}
    "#
    );

    let compilation = compilation(&source);

    let unit = compilation
        .lowered_unit(source_function_body_key(&compilation, "selected"))
        .expect("the function must lower");

    reported_messages(&compilation, lowered_mir(&unit))
}

#[test]
fn a_failed_operator_names_what_went_wrong() {
    let overflow = |part: &str, ty: &str| format!("integer overflow: {part} does not fit in {ty}");

    for (operation, expected) in [
        ("left + right", vec![overflow("the result of the addition", "u8")]),
        ("left - right", vec![overflow("the result of the subtraction", "u8")]),
        ("left * right", vec![overflow("the result of the multiplication", "u8")]),
        ("left / right", vec!["division by zero".to_owned()]),
        ("left % right", vec!["division by zero".to_owned()]),
        (
            "signed / other",
            vec![
                "division by zero".to_owned(),
                overflow("the result of the division", "i32"),
            ],
        ),
        ("-signed", vec![overflow("the negated value", "i32")]),
        ("left << right", vec!["the shift amount is not between 0 and 7".to_owned()]),
        (
            "signed >> other",
            vec!["the shift amount is not between 0 and 31".to_owned(); 2],
        ),
        (
            "signed ** other",
            vec![
                "the exponent is negative".to_owned(),
                overflow("the power", "i32"),
                overflow("the power", "i32"),
            ],
        ),
    ] {
        assert_eq!(messages("", &format!("_ = {operation};")), expected, "{operation}");
    }
}

#[test]
fn a_failed_index_names_the_length() {
    assert_eq!(
        messages("", "_ = values[index];"),
        ["index out of range: the index is not less than the length"]
    );

    assert_eq!(
        messages("", "_ = &values[index..3];"),
        [
            "slice out of range: the start is after the end",
            "slice out of range: the end is greater than the length",
        ]
    );
}

#[test]
fn a_failed_assertion_without_a_message_shows_its_source() {
    assert_eq!(
        messages("", "assert(left\n                ==   right);"),
        ["assertion failed: left == right"]
    );

    assert_eq!(
        messages("", r#"assert(left == right, "the bytes differ");"#),
        ["the bytes differ"]
    );
}

#[test]
fn a_failed_contract_says_which_side_broke_it() {
    let declaration = r#"
        func halved(pos value: i32) -> i32
            requires(assert(value > 1))
            ensures(assert(result > 0))
        {
            return value - 5;
        }
    "#;

    assert_eq!(messages(declaration, "_ = halved(signed);"), ["requirement not met: value > 1"]);

    let compilation = compilation(&format!("module app;\n{declaration}"));

    let unit = compilation
        .lowered_unit(source_function_body_key(&compilation, "halved"))
        .expect("the function must lower");

    assert_eq!(
        reported_messages(&compilation, lowered_mir(&unit)),
        ["promise not kept: result > 0"]
    );
}
