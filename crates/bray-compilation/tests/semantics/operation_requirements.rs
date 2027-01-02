use bray_diagnostics::DiagnosticNoteKind;
use bray_messages::DiagnosticRenderer;

use crate::test_support::compilation;

/// Returns the kind and the text of the help for the only error of a program with this declaration.
fn help(declaration: &str) -> (DiagnosticNoteKind, String) {
    let compilation = compilation(&format!("module app;\n{declaration}"));
    let diagnostic = bray_testing::single_diagnostic(compilation.check_diagnostics());
    let rendered = DiagnosticRenderer::english().render(diagnostic);

    let [note] = rendered.notes() else {
        panic!("{declaration}: {:?}", rendered.notes());
    };

    (diagnostic.notes()[0].kind(), note.message().to_owned())
}

#[test]
fn an_operation_that_may_not_fit_names_the_requirement_that_it_needs() {
    for (signature, operation, requirement) in [
        (
            "const func area(pos width: u32, height: u32) -> u32",
            "width * height",
            "width * height <= u32.MAX",
        ),
        (
            "const func minutes(pos count: i64) -> i64",
            "count * 60",
            "count * 60 >= i64.MIN && count * 60 <= i64.MAX",
        ),
        (
            "const func next(pos value: usize) -> usize",
            "value + 1",
            "value + 1 <= usize.MAX",
        ),
        ("const func previous(pos value: u8) -> u8", "value - 1", "value - 1 >= 0"),
        ("const func next(pos value: i8) -> i8", "value + 1", "value + 1 <= i8.MAX"),
        ("const func larger(pos value: i8) -> i8", "value - -1", "value - -1 <= i8.MAX"),
        ("const func opposite(pos value: i16) -> i16", "-value", "value != i16.MIN"),
        (
            "const func power(pos value: i32, exponent: i32) -> i32",
            "value ** exponent",
            "exponent >= 0 && value ** exponent >= i32.MIN && value ** exponent <= i32.MAX",
        ),
        (
            "const func half(pos value: i32, by: i32) -> i32",
            "value / by",
            "by != 0 && (by != -1 || value != i32.MIN)",
        ),
        ("const func shifted(pos value: u32, by: u32) -> u32", "value << by", "by < 32"),
        (
            "func sum(pos left: u8, right: u8) -> u8 executes(total)",
            "left + right",
            "left + right <= u8.MAX",
        ),
    ] {
        let (kind, text) = help(&format!("{signature} {{ return {operation}; }}"));

        assert_eq!(kind, DiagnosticNoteKind::RequireIntegerOperation, "{signature}");

        assert!(
            text.starts_with(&format!("Add `requires(assert({requirement}))` to this declaration")),
            "{signature}: {text}"
        );
    }
}

#[test]
fn a_method_names_its_receiver_in_the_requirement() {
    let (kind, text) = help(
        "trait Twice { const func twice() -> Self; }
         impl NumberTwice = u32(Twice) { const func twice() -> u32 { return self * 2; } }",
    );

    assert_eq!(kind, DiagnosticNoteKind::RequireIntegerOperation);
    assert!(text.starts_with("Add `requires(assert(self * 2 <= u32.MAX))`"), "{text}");
}

#[test]
fn an_operation_on_other_values_names_no_requirement() {
    for declaration in [
        "const func raised(pos value: u8) -> u8 { let mut held: u8 = value; held += 1; return held; }",
        "const func sum(pos values: [u32; 3]) -> u32
         {
             let mut total: u32 = 0;
             for value in values { total += value.*; }
             return total;
         }",
        "struct Pair { left: u32; const func twice() -> u32 { return self.left * 2; } }",
    ] {
        let (kind, text) = help(declaration);

        assert_eq!(kind, DiagnosticNoteKind::GuardIntegerOperation, "{declaration}");
        assert!(text.contains("`saturating_add`") && text.contains("`checked_add`"), "{text}");
    }
}

#[test]
fn a_declaration_with_the_named_requirement_is_valid() {
    for (signature, operation, requirement) in [
        (
            "area(pos width: u32, height: u32) -> u32",
            "width * height",
            "width * height <= 4294967295",
        ),
        ("previous(pos value: u8) -> u8", "value - 1", "value - 1 >= 0"),
        ("opposite(pos value: i16) -> i16", "-value", "value != -32768"),
        (
            "power(pos value: i32, exponent: i32) -> i32",
            "value ** exponent",
            "exponent >= 0 && value ** exponent >= -2147483648 && value ** exponent <= 2147483647",
        ),
        (
            "half(pos value: i32, by: i32) -> i32",
            "value / by",
            "by != 0 && (value != -2147483648 || by != -1)",
        ),
    ] {
        let source =
            format!("module app; const func {signature} requires(assert({requirement})) {{ return {operation}; }}");

        bray_testing::assert_goal_state_diagnostic_outcome(compilation(&source).check_diagnostics(), None, &source);
    }
}
