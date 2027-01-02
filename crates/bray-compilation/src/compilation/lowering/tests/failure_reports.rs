use bray_ir::{MirOperationKind, MirPanicPlace};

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

/// Returns the places that the panics of `selected` name, and what its failed calls do with the places of their callees.
fn panic_places(source: &str) -> (Vec<MirPanicPlace>, Vec<Option<MirPanicPlace>>) {
    let compilation = compilation(source);

    assert!(
        !compilation.check_diagnostics().has_errors(),
        "{:#?}",
        compilation.check_diagnostics()
    );

    let unit = compilation
        .lowered_unit(source_function_body_key(&compilation, "selected"))
        .expect("the function must lower");

    let operations = lowered_mir(&unit).operations();

    let own = operations.iter().filter_map(|operation| match operation.kind() {
        MirOperationKind::PanicReport { place, .. } => Some(*place),
        _ => None,
    });

    let calls = operations.iter().filter_map(|operation| match operation.kind() {
        MirOperationKind::PlacePanic { call, .. } => Some(*call),
        _ => None,
    });

    (own.collect(), calls.collect())
}

#[test]
fn a_failed_call_names_the_place_that_its_callee_asks_for() {
    let declarations = r#"
        @track_caller
        func marked(pos value: i32) {}

        func plain(pos value: i32) {}

        callable Callee = func(pos value: i32);
    "#;

    let places = |directive: &str, body: &str| {
        panic_places(&format!(
            "module app;\n{declarations}\n{directive}\nfunc selected(pos value: i32, pos callee: Callee)\n{{\n{body}\n}}\n"
        ))
    };

    let own = MirPanicPlace::Own;
    let caller = MirPanicPlace::Caller;

    for (body, outside, inside) in [
        ("_ = value + 1;", (vec![own], vec![]), (vec![caller], vec![])),
        ("marked(value);", (vec![], vec![Some(own)]), (vec![], vec![Some(caller)])),
        // The panic of another callable keeps its place, also when it passes a body whose own panics name the caller.
        ("plain(value);", (vec![], vec![]), (vec![], vec![None])),
        ("callee(value);", (vec![], vec![]), (vec![], vec![None])),
    ] {
        assert_eq!(places("", body), outside, "{body}");
        assert_eq!(places("@track_caller", body), inside, "{body}");
    }
}

#[test]
fn a_failed_operator_of_a_type_names_the_place_that_its_implementation_asks_for() {
    for (directive, expected) in [
        ("", vec![]),
        ("@track_caller", vec![Some(MirPanicPlace::Own)]),
    ] {
        let (_, calls) = panic_places(&format!(
            r#"
            module app;

            struct Meter {{ value: i32; }}

            impl MeterAdd = Meter(Add<Meter>)
            {{
                type Output = Meter;

                {directive}
                func add(pos rhs: &Meter) -> Meter
                {{
                    return {{ value = self.value + rhs.value }};
                }}
            }}

            func selected(pos left: Meter, pos right: Meter) -> Meter
            {{
                return left + right;
            }}
        "#
        ));

        assert_eq!(calls, expected, "{directive}");
    }
}

#[test]
fn an_awaited_call_names_its_place_when_the_callee_asks_for_it() {
    for (body, expected) in [
        ("await marked(value);", vec![Some(MirPanicPlace::Own)]),
        // The call only makes the future here, and another expression awaits it.
        ("let pending = marked(value); await pending;", vec![]),
        ("await plain(value);", vec![]),
    ] {
        let (_, calls) = panic_places(&format!(
            r#"
            module app;

            @track_caller
            async func marked(pos value: i32) {{}}

            async func plain(pos value: i32) {{}}

            async func selected(pos value: i32)
            {{
                {body}
            }}
        "#
        ));

        assert_eq!(calls, expected, "{body}");
    }
}
