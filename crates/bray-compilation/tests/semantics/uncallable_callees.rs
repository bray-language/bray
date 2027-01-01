use bray_diagnostics::{DiagnosticKind, DiagnosticNoteKind};
use bray_testing::assert_goal_state_diagnostic_kind;

use super::support::fixtures::source_errors;
use crate::test_support::compilation;

const DECLARATIONS: &str = r#"
    module app;

    struct Point { x: i32 = 0; }
    struct Named { x: i32; construct start() -> Self { return { x = 1 }; } }
    struct Holder<T> { value: T; }
    union Shape { Circle(radius: i32); Square; }

    struct Whole { value: i32; construct(pos value: i32) -> Self { return { value = value }; } }
"#;

fn source(function: &str) -> String {
    format!("{DECLARATIONS}{function}")
}

/// Checks a function with a call of `callee` and compares the only error, which is at the callee, and its hint.
fn assert_uncallable(function: &str, kind: DiagnosticKind, callee: &str, note: Option<DiagnosticNoteKind>) {
    let source = source(function);

    assert_eq!(source_errors(&source), [(kind, callee.to_owned())], "{function}");

    let application = compilation(&source);
    let diagnostics = application.check_diagnostics();

    assert_goal_state_diagnostic_kind(diagnostics, kind);

    let diagnostic = diagnostics.by_kind(kind).next().expect("the error was just found");
    let notes = diagnostic.notes().iter().map(|note| note.kind()).collect::<Vec<_>>();

    assert_eq!(notes, note.into_iter().collect::<Vec<_>>(), "{function}");
}

#[test]
fn a_call_of_a_type_without_an_unnamed_constructor_says_how_to_make_a_value() {
    use DiagnosticNoteKind::{ConstructFromFields, ConstructVariant, ConvertNumberByRule};

    for (call, callee, note) in [
        ("Point()", "Point", ConstructFromFields),
        ("Point(x = 1)", "Point", ConstructFromFields),
        ("Named(1)", "Named", ConstructFromFields),
        ("Holder<i32>(1)", "Holder", ConstructFromFields),
        ("Shape(1)", "Shape", ConstructVariant),
        ("Ordering(1)", "Ordering", ConstructVariant),
        ("u32(1)", "u32", ConvertNumberByRule),
    ] {
        assert_uncallable(
            &format!("func run() {{ _ = {call}; }}"),
            DiagnosticKind::CheckingNoUnnamedConstructor,
            callee,
            Some(note),
        );
    }
}

#[test]
fn a_call_of_a_value_that_is_not_callable_names_its_type() {
    let assert_value = |function: &str, callee: &str, note| {
        assert_uncallable(function, DiagnosticKind::CheckingUncallableValue, callee, note);
    };

    let dereference = Some(DiagnosticNoteKind::DereferenceCallable);

    assert_value("func run(pos value: i32) { value(1); }", "value", None);
    assert_value("func run(pos point: Point) { point.x(1); }", "point.x", None);

    assert_value(
        "func run(pos point: Point) { _ = point.x(); }",
        "point.x",
        Some(DiagnosticNoteKind::ReadMemberWithoutCall),
    );

    assert_value(
        "func run(pos action: &func(pos value: i32)) { action(1); }",
        "action",
        dereference,
    );

    assert_value(
        "func run(pos action: box func(pos value: i32)) { action(1); }",
        "action",
        dereference,
    );
}

#[test]
fn a_call_with_candidates_or_an_unknown_callee_keeps_its_own_error() {
    for (function, kind, text) in [
        (
            "func run() { _ = Whole(true); }",
            DiagnosticKind::CheckingIncompatibleExpressionType,
            "true",
        ),
        ("func run() { missing(1); }", DiagnosticKind::BindingUnresolvedName, "missing"),
    ] {
        assert_eq!(source_errors(&source(function)), [(kind, text.to_owned())], "{function}");
    }
}

#[test]
fn a_callable_behind_a_borrow_is_called_with_a_dereference() {
    let function = "func run(pos action: &func(pos value: i32)) { action.*(1); }";

    assert_eq!(source_errors(&source(function)), [], "{function}");
}
