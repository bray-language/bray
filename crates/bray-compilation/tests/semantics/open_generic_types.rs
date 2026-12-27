use bray_diagnostics::DiagnosticKind;

use super::support::fixtures::assert_source_errors;

const DECLARATIONS: &str = r#"
    module app;

    union Edge<Value>
    {
        Open;
        At(pos value: Value);
    }

    struct Holder<Value>
    {
        value: Value;
    }

    struct Fixed<const SIZE: usize>
    {
        value: u32;

        static func make() -> u32 { return 1; }
    }

    struct Line<Key>
        with(Key: Copyable)
    {
        key: Key;

        func edge(pos edge: Edge<Key>) {}

        func edges(pos first: Edge<Key>, pos second: Edge<Key>) {}

        func holder(pos holder: Holder<Key>) {}
    }

    func generic<Key>(pos line: &Line<Key>, pos edge: Edge<Key>)
        with(Key: Copyable)
    {
    }
"#;

#[test]
fn a_parameter_says_what_the_open_arguments_of_a_construction_are() {
    for argument in [
        "line.edge(Edge.Open)",
        "line.edge(Edge.At(1))",
        "line.edge(if line.key > 2 { yield Edge.Open; } else { yield Edge.At(3); })",
        "line.edges(Edge.Open, Edge.At(4))",
        "line.holder(Holder { value = 3 })",
        "generic(&line, Edge.Open)",
        "generic(&line, Edge.At(1))",
        "generic<u64>(&line, Edge.Open)",
    ] {
        let body = format!("func use_line(pos line: Line<u64>) {{ {argument}; }}");

        assert_source_errors(&format!("{DECLARATIONS}{body}"), &[], argument);
    }
}

#[test]
fn a_result_says_what_the_open_arguments_of_a_construction_are() {
    for body in [
        "func edge() -> Edge<u64> { return Edge.Open; }",
        "func edge() -> Edge<u64>? { return Edge.Open; }",
        "func edge() -> Edge<u64>? { return Edge.At(1); }",
        "func holder() -> Holder<u64> { return Holder { value = 1 }; }",
        "func holder() -> Holder<u64>? { return Holder { value = 1 }; }",
    ] {
        assert_source_errors(&format!("{DECLARATIONS}{body}"), &[], body);
    }
}

#[test]
fn written_arguments_give_a_variant_its_type() {
    for (body, expected) in [
        (
            "func use_line(pos line: Line<u64>) { let edge = Edge<u64>.Open; line.edge(edge); }",
            &[][..],
        ),
        (
            "func use_line(pos line: Line<u64>) { let edge = Edge<u64>.At(1); line.edge(edge); }",
            &[],
        ),
        (
            "func main() { let edge: Edge<i32> = Edge<u64>.Open; }",
            &[(DiagnosticKind::CheckingIncompatibleExpressionType, "Edge<u64>.Open")],
        ),
        (
            "func main() { let edge: Edge<i32> = Edge<u64>.At(1); }",
            &[(DiagnosticKind::CheckingIncompatibleExpressionType, "Edge<u64>.At(1)")],
        ),
    ] {
        assert_source_errors(&format!("{DECLARATIONS}{body}"), expected, body);
    }
}

#[test]
fn a_construction_with_open_arguments_needs_a_type_from_its_context() {
    for (construction, reported) in [
        ("Edge.Open", "Edge.Open"),
        ("Edge.At(1)", "Edge.At(1)"),
        ("Edge.At(.Open)", ".Open"),
        (".Open", ".Open"),
        (".At(1)", ".At(1)"),
        ("Holder { value = 3 }", "{ value = 3 }"),
        ("(Edge.Open, 1)", "Edge.Open"),
        ("&Edge.Open", "Edge.Open"),
    ] {
        assert_source_errors(
            &format!("{DECLARATIONS}func main() {{ let value = {construction}; }}"),
            &[(DiagnosticKind::CheckingCannotInferExpressionType, reported)],
            construction,
        );
    }
}

#[test]
fn a_nullable_place_takes_a_construction_with_open_arguments() {
    let declarations = format!("{DECLARATIONS} func take(pos edge: Edge<u64>?) {{}}");

    for body in [
        "func main() { let edge: Edge<u64>? = Edge.Open; }",
        "func main() { let edge: Edge<u64>? = Edge.At(1); }",
        "func main() { let holder: Holder<u64>? = Holder { value = 1 }; }",
        "func main() { take(Edge.Open); take(Edge.At(1)); }",
        "func edge() -> Edge<u64>? { return if true { yield Edge.Open; } else { yield Edge.At(1); }; }",
    ] {
        assert_source_errors(&format!("{declarations}{body}"), &[], body);
    }
}

#[test]
fn a_static_function_of_a_generic_union_keeps_its_nullable_result() {
    assert_source_errors(
        r#"
            module app;

            union Edge<Value>
            {
                Open;
                At(pos value: Value);

                static func find(pos value: Value) -> Edge<Value>? { return Edge.At(value); }
            }

            func main()
            {
                let edge: Edge<u64>? = Edge<u64>.find(1);
            }
        "#,
        &[],
        "a function named through a union",
    );
}

#[test]
fn a_construction_reports_an_error_in_its_written_type_once() {
    for (construction, kind, reported) in [
        (
            "Edge<u64, u64>.Open",
            DiagnosticKind::BindingGenericArgumentCountMismatch,
            "Edge<u64, u64>",
        ),
        (
            "Holder<u64, u64> { value = 1 }",
            DiagnosticKind::BindingGenericArgumentCountMismatch,
            "Holder<u64, u64>",
        ),
        (
            "Fixed<1 / 0> { value = 1 }",
            DiagnosticKind::CheckingConstantDivisionByZero,
            "1 / 0",
        ),
        ("Fixed<1 / 0>.make()", DiagnosticKind::CheckingConstantDivisionByZero, "1 / 0"),
        ("Edge<Missing>.At(1)", DiagnosticKind::BindingUnresolvedName, "Missing"),
        (
            "Holder<Missing> { value = 1 }",
            DiagnosticKind::BindingUnresolvedName,
            "Missing",
        ),
    ] {
        assert_source_errors(
            &format!("{DECLARATIONS}func main() {{ let value = {construction}; }}"),
            &[(kind, reported)],
            construction,
        );
    }
}

#[test]
fn an_argument_of_an_unknown_function_gets_no_other_error() {
    for argument in [
        "Edge.Open",
        "Edge.At(1)",
        ".Open",
        ".At(1)",
        "{ value = 1 }",
        "Holder { value = 1 }",
    ] {
        assert_source_errors(
            &format!("{DECLARATIONS}func main() {{ missing({argument}); }}"),
            &[(DiagnosticKind::BindingUnresolvedName, "missing")],
            argument,
        );
    }
}
