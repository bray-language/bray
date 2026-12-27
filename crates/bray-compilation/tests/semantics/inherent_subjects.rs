//! The types that an implementation without a trait can add members to.

use bray_diagnostics::DiagnosticKind;
use bray_testing::assert_goal_state_diagnostic_kind;

use crate::support::fixtures::assert_source_errors;
use crate::test_support::compilation;

#[test]
fn an_unknown_name_is_no_subject_without_a_trait() {
    assert_source_errors(
        "module app; struct Point { x: u32; } impl Pont { func value() -> u32 { return self.x; } }",
        &[(DiagnosticKind::BindingUnresolvedName, "Pont")],
        "a misspelled type",
    );

    assert_source_errors(
        "module app; trait Shown { func show(); } impl T(Shown) { func show() {} }",
        &[],
        "a parameter as the subject of a trait",
    );
}

#[test]
fn a_package_adds_members_only_to_its_own_types() {
    for (subject, errors) in [
        ("Point", &[][..]),
        ("Pair<T>", &[]),
        ("string", &[(DiagnosticKind::CheckingForeignInherentImplementation, "string")]),
        ("u8", &[(DiagnosticKind::CheckingForeignInherentImplementation, "u8")]),
        (
            "Result<T, E>",
            &[(DiagnosticKind::CheckingForeignInherentImplementation, "Result<T, E>")],
        ),
        (
            "bytes<4>",
            &[(DiagnosticKind::CheckingForeignInherentImplementation, "bytes<4>")],
        ),
        (
            "Callback",
            &[(DiagnosticKind::CheckingForeignInherentImplementation, "Callback")],
        ),
    ] {
        assert_source_errors(
            &format!(
                "module app; struct Point {{}} struct Pair<T> {{ value: T; }} callable Callback = func(); impl {subject} {{ static func one() -> u32 {{ return 1; }} }}"
            ),
            errors,
            subject,
        );
    }

    let foreign = compilation("module app; impl string { static func one() -> u32 { return 1; } }");

    assert_goal_state_diagnostic_kind(
        foreign.check_diagnostics(),
        DiagnosticKind::CheckingForeignInherentImplementation,
    );
}
