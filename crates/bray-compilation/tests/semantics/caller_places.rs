use bray_diagnostics::DiagnosticKind;

use crate::support::fixtures::assert_source_errors;

#[test]
fn only_a_callable_with_a_body_and_a_caller_names_its_caller_in_panics() {
    for (declaration, expected) in [
        ("@track_caller func selected() {}", None),
        ("@track_caller async func selected() {}", None),
        ("@track_caller trusted func selected() {}", None),
        (
            "@track_caller extern func selected();",
            Some(DiagnosticKind::DeclarationInvalidDirectiveTarget),
        ),
        (
            "@track_caller @track_caller func selected() {}",
            Some(DiagnosticKind::DeclarationDuplicateDirective),
        ),
        (
            "@track_caller @entrypoint func selected() {}",
            Some(DiagnosticKind::DeclarationIncompatibleDirectives),
        ),
    ] {
        let compilation = crate::test_support::compilation(&format!("module app;\n\n{declaration}\n"));

        let found = compilation
            .check_diagnostics()
            .iter()
            .map(bray_diagnostics::Diagnostic::kind)
            .filter(|kind| {
                matches!(
                    kind,
                    DiagnosticKind::DeclarationInvalidDirectiveTarget
                        | DiagnosticKind::DeclarationDuplicateDirective
                        | DiagnosticKind::DeclarationIncompatibleDirectives
                )
            })
            .collect::<Vec<_>>();

        assert_eq!(found, Vec::from_iter(expected), "{declaration}");
    }
}

#[test]
fn the_directive_is_not_a_part_of_the_type_of_a_callable() {
    assert_source_errors(
        r#"
        module app;

        callable Step = func(pos value: i32) -> i32;

        @track_caller
        func marked(pos value: i32) -> i32
        {
            return value + 1;
        }

        func selected() -> i32
        {
            let step: Step = marked;

            return step(1);
        }
        "#,
        &[],
        "a function value",
    );
}
