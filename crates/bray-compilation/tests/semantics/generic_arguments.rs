use bray_compilation::Compilation;
use bray_diagnostics::{
    DiagnosticArgName, DiagnosticCallableArgumentRejection, DiagnosticKind, DiagnosticSelectionRejectionReason,
};
use bray_testing::assert_goal_state_diagnostic_kind;

use super::support::selection::selection_rejections;
use crate::test_support::compilation;

/// A program in which `check` runs `statement` with an `i32`, a `u8`, a `u32` and an array of four bytes.
fn calling(statement: &str) -> Compilation {
    compilation(&format!(
        r#"
            module app;

            struct Holder {{ number: i32; }}
            struct Other {{}}

            trait Named {{ func name() -> i32; }}
            impl Holder(Named) {{ func name() -> i32 {{ return self.number; }} }}

            impl Holder
            {{
                func echo<T>(pos value: T) -> T {{ return value; }}

                func area(pos a: i32, pos b: i32) -> i32 {{ return a; }}
                func scaled<T>(pos a: i32, pos b: i32, pos c: T) -> T {{ return c; }}
                overload size = {{ area, scaled }}

                static func empty(pos a: i32, pos b: i32) -> i32 {{ return a; }}
                static func filled<T>(pos a: i32, pos b: i32, pos c: T) -> T {{ return c; }}
                overload make = {{ empty, filled }}
            }}

            func echo<T>(pos value: T) -> T {{ return value; }}
            func first<T>(pos a: T, pos b: T) -> T with(disposable<T>()) {{ return a; }}
            func chosen<R, T>(pos value: T) -> R? with(disposable<T>()) {{ return none; }}
            func empty<T>() -> T? {{ return none; }}
            func filled<T>(pos a: T, pos b: T? = none) -> T with(disposable<T>()) {{ return a; }}
            func present<T>(pos value: T?) -> T? {{ return value; }}
            func count<T, const N: usize>(pos items: &[T; N]) -> usize {{ return N; }}
            func beside<T>(pos value: T, pos other: &view Named) -> T {{ return value; }}

            func one<T>(pos value: T) -> T {{ return value; }}
            func two<T>(pos value: T, pos other: T) -> T with(disposable<T>()) {{ return value; }}
            overload some = {{ one, two }}

            func plain(pos value: i32) -> i32 {{ return value; }}
            func whole<T>(pos value: i32, pos other: T) -> i32 with(disposable<T>(), integer<T>()) {{ return value; }}
            overload mixed = {{ plain, whole }}

            func open<T>(pos value: T) -> T {{ return value; }}
            func counted<T>(pos value: i32, pos other: T) -> i32 with(disposable<T>(), integer<T>()) {{ return value; }}
            overload generic = {{ open, counted }}

            func short(pos value: i32) -> i32 {{ return value; }}
            func bytes_only(pos value: u8, pos other: u8) -> i32 {{ return 1; }}
            func fitting<T>(pos value: i32, pos other: T) -> T {{ return other; }}
            overload pick = {{ short, bytes_only, fitting }}

            func other_bytes(pos value: u8, pos other: u8) -> i32 {{ return 1; }}
            func other_fitting<T>(pos value: i32, pos other: T) -> T {{ return other; }}
            overload choose = {{ other_bytes, other_fitting }}

            func shown(pos value: &view Named) -> i32 {{ return value.name(); }}
            func shown_pair<A, B>(pos value: A, pos other: B) -> i32 with(disposable<A>(), disposable<B>()) {{ return 1; }}
            overload show = {{ shown, shown_pair }}

            func tupled(pos value: (&view Named, u8)) -> i32 {{ return 1; }}
            func tupled_pair<A, B>(pos value: A, pos other: B) -> i32 with(disposable<A>(), disposable<B>()) {{ return 1; }}
            overload show_tuple = {{ tupled, tupled_pair }}

            func tupled_first(pos value: (&view Named, u8)) -> i32 {{ return 1; }}
            func tupled_same<T>(pos value: T, pos other: T?) -> i32 with(disposable<T>()) {{ return 1; }}
            overload show_first = {{ tupled_first, tupled_same }}

            func viewed(pos value: &view Named, pos other: u8) -> i32 {{ return 1; }}
            func alike<T>(pos value: T, pos other: T) -> i32 with(disposable<T>()) {{ return 1; }}
            overload show_with = {{ viewed, alike }}

            func lone(pos value: i32) -> i32 {{ return value; }}
            func triple<T>(pos a: i32, pos b: i32, pos c: T) -> T {{ return c; }}
            overload few = {{ lone, triple }}

            func near(pos a: bool, pos b: bool, pos c: bool) -> i32 {{ return 1; }}
            func far<T>(pos a: T, pos b: T, pos c: i32, pos d: i32) -> i32 with(disposable<T>(), integer<T>()) {{ return 1; }}
            overload distant = {{ near, far }}

            func nothing<T>(pos value: T?) -> i32 with(disposable<T>()) {{ return 1; }}
            func nothing_else(pos value: u8?, pos other: i32) -> i32 {{ return 1; }}
            overload unknown = {{ nothing, nothing_else }}

            func optional<T>(pos value: T, pos other: u8?) -> i32 with(disposable<T>()) {{ return 1; }}
            func optional_three(pos a: i32, pos b: u8?, pos c: i32) -> i32 {{ return 1; }}
            overload maybe = {{ optional_three, optional }}

            func painted<T>(pos value: &u8, pos seen: &Holder, pos other: T) -> i32 with(disposable<T>()) {{ return 1; }}
            func drawn<T>(pos value: T, pos seen: &view Named, pos other: i32) -> i32 with(disposable<T>()) {{ return 1; }}
            overload draw = {{ painted, drawn }}

            func numbered(pos value: u8?, pos other: (&view Named, u8)) -> i32 {{ return 1; }}
            func flagged(pos value: i32, pos other: bool) -> i32 {{ return 1; }}
            overload shaped = {{ numbered, flagged }}

            func pair_beside(pos value: (&view Named, u8), pos other: i32) -> i32 {{ return 1; }}
            func pair_alike<T>(pos value: T, pos other: T) -> i32 with(disposable<T>()) {{ return 1; }}
            overload show_pair = {{ pair_beside, pair_alike }}

            func list_beside(pos value: [(&view Named)?; 2], pos other: i32) -> i32 {{ return 1; }}
            func list_alike<T>(pos value: T, pos other: T) -> i32 with(disposable<T>()) {{ return 1; }}
            overload show_list = {{ list_beside, list_alike }}

            func check(pos number: i32, pos small: u8, pos wide: u32, pos bytes: &[u8; 4], pos holder: &Holder) -> i32
            {{
                {statement}

                return number;
            }}
        "#
    ))
}

#[test]
fn ordinary_arguments_decide_generic_arguments() {
    let rejected = [
        "let value: i32 = echo(number);",
        "let value: i32 = echo(1);",
        "let value: u8 = first(small, 1);",
        "let value: u8 = first(1, small);",
        "let value: u8? = chosen<u8>(number);",
        "let value: u8 = filled(small);",
        "let value: u8 = filled(1, small);",
        "let value: u8? = present(small);",
        "let value: usize = count(bytes);",
        "let value: i32 = holder.echo(number);",
        "let value: u8 = some(small);",
        "let value: u8 = some(1, small);",
        "let local = Holder { number = 1 }; let value: i32 = beside(number, &local);",
        "let value: i32 = echo(return 1);",
        "let value: i32 = pick(number, 2);",
        "let value: i32 = pick(number, 300);",
        "let value: i32 = choose(number, 2);",
        "let local = Holder { number = 1 }; let value: i32 = show(&local);",
        "let local = Holder { number = 1 }; let value: i32 = show_tuple((&local, 1));",
        "let local = Holder { number = 1 }; let value: i32 = show_first((&local, 1));",
        "let local = Holder { number = 1 }; let value: i32 = show_with(&local, 1);",
        "let value: i32 = optional(1, 1);",
        "let value: i32 = maybe(1, 1);",
        "let local = Holder { number = 1 }; let value: i32 = draw(1, &local, 1);",
        "let local = Holder { number = 1 }; let value: i32 = shaped(2, (&local, 1));",
        "let local = Holder { number = 1 }; let value: i32 = draw(plain(1), &local, 1);",
        "let local = Holder { number = 1 }; let value: i32 = show_pair((&local, 1), 2);",
        "let local = Holder { number = 1 }; let value: i32 = show_pair((&local, small), 2);",
        "let local = Holder { number = 1 }; let value: i32 = show_list([&local, none], 2);",
    ]
    .into_iter()
    .map(|statement| (statement, calling(statement)))
    .filter(|(_, application)| application.check_diagnostics().has_errors())
    .map(|(statement, application)| {
        let errors = application
            .check_diagnostics()
            .errors()
            .map(|error| error.kind())
            .collect::<Vec<_>>();

        (statement, errors)
    })
    .collect::<Vec<_>>();

    assert!(rejected.is_empty(), "{rejected:#?}");
}

#[test]
fn undecided_generic_arguments_are_named() {
    for (statement, parameter) in [
        ("let value: i32? = empty();", "T"),
        ("let value: u8? = chosen(number);", "R"),
    ] {
        let application = calling(statement);
        let diagnostics = application.check_diagnostics();

        assert_goal_state_diagnostic_kind(diagnostics, DiagnosticKind::CheckingUndecidedGenericArgument);

        let diagnostic = diagnostics
            .errors()
            .next()
            .unwrap_or_else(|| panic!("{statement} must be rejected"));

        assert!(
            diagnostic
                .args()
                .iter()
                .any(|argument| argument.name() == DiagnosticArgName::ReferencedName
                    && format!("{:?}", argument.value()).contains(parameter)),
            "{statement}\n{diagnostic:?}"
        );
    }
}

#[test]
fn arguments_that_disagree_have_the_wrong_type() {
    for statement in [
        "let value = first(number, wide);",
        "let value: u8 = echo(1);",
        "let value = count(number);",
        "let value = holder.echo<u8>(number);",
    ] {
        let application = calling(statement);
        let diagnostics = application.check_diagnostics();

        assert_goal_state_diagnostic_kind(diagnostics, DiagnosticKind::CheckingIncompatibleExpressionType);
        assert_eq!(diagnostics.errors().count(), 1, "{statement}\n{diagnostics:?}");
    }
}

#[test]
fn arguments_without_a_parameter_say_why() {
    use DiagnosticCallableArgumentRejection as Rejection;

    assert_argument_rejection("echo(1, 2)", |reason| {
        matches!(reason, Rejection::PositionalUnavailable { ordinal: 1, .. })
    });

    assert_argument_rejection("echo(other = 1)", |reason| matches!(reason, Rejection::UnknownName { .. }));

    assert_argument_rejection("holder.echo(other = 1)", |reason| {
        matches!(reason, Rejection::UnknownName { .. })
    });

    assert_argument_rejection("first(a = 1, 2)", |reason| {
        matches!(reason, Rejection::PositionalAfterNamed { ordinal: 1 })
    });

    assert_argument_rejection("first(1, a = 2)", |reason| {
        matches!(reason, Rejection::Duplicate { ordinal: 1, .. })
    });
}

/// Asserts that the only error of a call is that its one candidate rejects an argument for the expected reason.
#[track_caller]
fn assert_argument_rejection(call: &str, is_expected: impl Fn(&DiagnosticCallableArgumentRejection) -> bool) {
    let application = calling(&format!("let value = {call};"));
    let diagnostics = application.check_diagnostics();

    assert_goal_state_diagnostic_kind(diagnostics, DiagnosticKind::CheckingIncompatibleCandidate);
    assert_eq!(diagnostics.errors().count(), 1, "{call}\n{diagnostics:?}");

    let diagnostic = diagnostics.errors().next().expect("the call has one error");

    let [rejection] = selection_rejections(diagnostic).rejections() else {
        panic!("{call} has one candidate: {diagnostic:?}");
    };

    assert!(
        matches!(rejection.reason(), DiagnosticSelectionRejectionReason::CallableArgument(reason) if is_expected(reason)),
        "{call}\n{rejection:?}"
    );
}

#[test]
fn an_overload_lists_every_generic_candidate_that_rejects_an_argument() {
    let application = calling("let value: u8 = some(1, small); let other = some(1, 2, 3);");
    let diagnostics = application.check_diagnostics();

    assert_goal_state_diagnostic_kind(diagnostics, DiagnosticKind::CheckingIncompatibleCandidate);
    assert_eq!(diagnostics.errors().count(), 1, "{diagnostics:?}");

    let diagnostic = diagnostics.errors().next().expect("the last call must be rejected");

    assert_eq!(selection_rejections(diagnostic).rejections().len(), 2);
}

#[test]
fn an_overload_keeps_quiet_about_a_candidate_with_other_parameters() {
    for overload in ["mixed", "generic"] {
        for (arguments, expected) in [
            ("missing, 1", DiagnosticKind::BindingUnresolvedName),
            ("1, true", DiagnosticKind::CheckingTypeConditionNotSatisfied),
            ("1, none", DiagnosticKind::CheckingCannotInferExpressionType),
        ] {
            let call = format!("let value = {overload}({arguments});");
            let application = calling(&call);
            let diagnostics = application.check_diagnostics();

            assert_goal_state_diagnostic_kind(diagnostics, expected);
            assert_eq!(diagnostics.errors().count(), 1, "{call}\n{diagnostics:?}");
        }
    }
}

#[test]
fn an_overload_says_why_a_candidate_rejects_a_call_that_has_no_other_error() {
    for call in [
        "few(1, 2)",
        "holder.size(1)",
        "Holder.make(1)",
        "distant(true, true)",
    ] {
        let application = calling(&format!("let value = {call};"));
        let diagnostics = application.check_diagnostics();

        assert_goal_state_diagnostic_kind(diagnostics, DiagnosticKind::CheckingIncompatibleCandidate);

        let [diagnostic] = diagnostics.errors().collect::<Vec<_>>()[..] else {
            panic!("{call} has one error: {diagnostics:?}");
        };

        let rejections = selection_rejections(diagnostic).rejections();

        assert_eq!(rejections.len(), 2, "{call}\n{diagnostics:?}");

        // The types of the arguments say nothing about a candidate that has other parameters.
        for rejection in rejections {
            assert!(
                matches!(
                    rejection.reason(),
                    DiagnosticSelectionRejectionReason::CallableArgument(
                        DiagnosticCallableArgumentRejection::Missing { .. }
                            | DiagnosticCallableArgumentRejection::PositionalUnavailable { .. }
                    )
                ),
                "{call}\n{rejection:?}"
            );
        }
    }
}
