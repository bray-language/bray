use bray_diagnostics::DiagnosticKind;
use bray_testing::assert_goal_state_diagnostic_outcome;

use super::fixtures::{compilation, execution_consumer, export, implementation_dependency};

const API: &str = r#"
    module api;

    trait Named
    {
        func name() -> i32;
    }

    trait Shown
        with(Self: Named)
    {
        const func at(step: i32 = 1) -> i32
            executes(pure, total);

        func show() -> i32
            requires(assert(self.at() > 0))
        {
            return self.name();
        }
    }
"#;

/// Checks a package that uses the traits of another package.
#[track_caller]
fn assert_consumer(source: &str, expected: Option<DiagnosticKind>) {
    let consumer = execution_consumer(
        &compilation(API),
        &format!(
            "module app;
            using example.package.api;
            struct Plain {{}}
            {}",
            source.replace("API", "example.package.api")
        ),
    );

    assert_goal_state_diagnostic_outcome(consumer.check_diagnostics(), expected, source);
}

const SHOWN: &str = "impl Plain(API.Shown)
    {
        const func at(step: i32 = 2) -> i32 executes(pure, total) { return step; }
    }";

const NAMED: &str = "impl Plain(API.Named) { func name() -> i32 { return 1; } }";

#[test]
fn a_type_meets_the_constraints_on_self_of_another_package() {
    assert_consumer(&format!("{NAMED} {SHOWN}"), None);
    assert_consumer(SHOWN, Some(DiagnosticKind::CheckingTraitConstraintUnsatisfied));
}

#[test]
fn a_view_call_omits_an_argument_in_a_condition_of_another_package() {
    assert_consumer(
        &format!(
            "{NAMED} {SHOWN}
            func through(pos value: &view API.Shown) -> i32 {{ return value.show(); }}
            func generic<S>(pos value: &S) -> i32 with(S: API.Shown) {{ return value.show(); }}"
        ),
        None,
    );
}

#[test]
fn a_rule_for_copyable_types_leaves_out_types_of_other_packages_that_have_no_copy() {
    let provider = compilation(
        r#"
            module rules;

            trait Named { func name() -> i32; }

            impl CopyableNamed = T(Named)
                with(T: Copyable)
            {
                func name() -> i32 { return 1; }
            }

            struct Crate<T> { value: T; }

            @parts(Copyable)
            struct Card<T> { value: T; }
        "#,
    );

    for (subject, overlaps) in [
        ("example.package.rules.Crate<T>", false),
        ("Shelf<T>", false),
        ("example.package.rules.Card<T>", true),
        ("Label<T>", true),
    ] {
        let source = format!(
            r#"
                module app;

                using example.package.rules;

                struct Shelf<T> {{ value: T; }}

                @parts(Copyable)
                struct Label<T> {{ value: T; }}

                impl OwnNamed = {subject}(example.package.rules.Named)
                    with(T: example.package.rules.Named)
                {{
                    func name() -> i32 {{ return self.value.name() + 1; }}
                }}
            "#
        );

        let consumer =
            crate::test_support::compilation_with_dependencies(&source, [implementation_dependency(export(&provider))]);

        let kinds = consumer
            .check_diagnostics()
            .iter()
            .map(|diagnostic| diagnostic.kind())
            .collect::<Vec<_>>();

        assert_eq!(
            kinds.contains(&DiagnosticKind::CheckingOverlappingImplementation),
            overlaps,
            "{subject}: {kinds:?}"
        );

        assert!(overlaps || kinds.is_empty(), "{subject}: {kinds:?}");
    }
}
