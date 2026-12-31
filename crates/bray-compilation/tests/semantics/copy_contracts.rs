//! Which types can be copied.

use bray_diagnostics::DiagnosticKind;
use bray_testing::assert_goal_state_diagnostic_kind;

use crate::support::fixtures::source_errors;
use crate::test_support::compilation;

#[test]
fn an_implementation_cannot_make_a_type_copyable() {
    for declaration in [
        "impl Holder(Copyable) {}",
        "impl HolderCopies = Holder(Copyable) {}",
        "impl T(Copyable) {}",
    ] {
        let source = format!("module app; struct Holder {{ target: &mut i32; }} {declaration}");

        assert_eq!(
            source_errors(&source),
            [(DiagnosticKind::CheckingCopyContractImplemented, "Copyable".to_owned())],
            "{declaration}"
        );
    }

    let source = compilation("module app; struct Holder { value: i32; } impl Holder(Copyable) {}");

    assert_goal_state_diagnostic_kind(source.check_diagnostics(), DiagnosticKind::CheckingCopyContractImplemented);
}

#[test]
fn generic_code_copies_only_what_a_directive_makes_copyable() {
    let errors = |declaration: &str| {
        source_errors(&format!(
            r#"
                module app;

                {declaration}

                func twice<T>(pos value: &T) -> (T, T)
                    with(T: Copyable)
                {{
                    return (value.*, value.*);
                }}

                func caller(pos value: &Holder) -> (Holder, Holder)
                {{
                    return twice<Holder>(value);
                }}
            "#
        ))
    };

    assert_eq!(errors("@parts(Copyable) struct Holder { value: i32; }"), []);

    let kinds = errors("struct Holder { target: &mut i32; } impl Holder(Copyable) {}")
        .into_iter()
        .map(|(kind, _)| kind)
        .collect::<Vec<_>>();

    assert_eq!(
        kinds,
        [
            DiagnosticKind::CheckingCopyContractImplemented,
            DiagnosticKind::CheckingTypeLacksTrait,
        ]
    );
}

#[test]
fn a_type_gets_only_traits_that_are_made_from_parts() {
    let unsuited = r#"
        module app;

        trait Order {}

        @parts(Order)
        struct Point
        {
            x: i32;
        }
        "#;

    assert_eq!(
        source_errors(unsuited),
        [(DiagnosticKind::CheckingTraitNotFromParts, "Order".to_owned())]
    );

    assert_goal_state_diagnostic_kind(
        compilation(unsuited).check_diagnostics(),
        DiagnosticKind::CheckingTraitNotFromParts,
    );

    let missing = unsuited.replace("trait Order {}", "");

    assert_eq!(
        source_errors(&missing),
        [(DiagnosticKind::BindingUnresolvedName, "Order".to_owned())]
    );
}

#[test]
fn a_parts_directive_names_each_trait_once() {
    let source = r#"
        module app;

        @parts(Copyable, Copyable)
        struct Point
        {
            x: i32;
        }
        "#;

    assert_eq!(
        source_errors(source),
        [(DiagnosticKind::CheckingRepeatedPartsTrait, "Copyable".to_owned())]
    );

    assert_goal_state_diagnostic_kind(
        compilation(source).check_diagnostics(),
        DiagnosticKind::CheckingRepeatedPartsTrait,
    );
}
