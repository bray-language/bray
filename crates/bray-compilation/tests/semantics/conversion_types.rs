use bray_diagnostics::DiagnosticKind;

use super::support::fixtures::source_errors;

/// Returns the errors of a function that runs one statement.
fn errors(statement: &str) -> Vec<DiagnosticKind> {
    let source = format!(
        "module app; \
         struct Holder {{ number: i32; }} \
         func take(pos value: Holder) {{}} \
         func caller(pos small: u8, pos number: i32, pos flag: bool) {{ {statement} }}"
    );

    source_errors(&source).into_iter().map(|(kind, _)| kind).collect()
}

#[test]
fn a_conversion_must_give_the_type_of_its_place() {
    for statement in [
        "let result: i32 = small as u16;",
        "let result: Holder = small as i64;",
        "take(small as i64);",
        "let result = [number, small as i64];",
        "let result = if flag { yield small as i64; } else { yield number; };",
    ] {
        assert_eq!(errors(statement).len(), 1, "{statement}");
    }

    assert_eq!(
        errors("let result: i32 = small as u16;"),
        [DiagnosticKind::CheckingIncompatibleExpressionType]
    );
}
