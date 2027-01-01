//! The contracts of callable types in constraints, in implementation headers and on inputs with computed types, and the
//! names of their parameters.

use bray_diagnostics::{DiagnosticKind, DiagnosticNoteKind};

use crate::support::fixtures::assert_source_errors;
use crate::test_support::compilation;

const DECLARATIONS: &str = "module app;
    const LIMIT: i32 = 7;
    const LENGTH: usize = 3;
    trait Accepts<T> {}
    trait Source { type Item; }
    struct Sink {}
    struct Point { x: i32; }
    impl Point(Equatable<Point>) { const func equals(pos rhs: &Point) -> bool { return self.x == rhs.x; } }
    impl Point(Source) { type Item = [i32; 2]; }
    const func unchanged(pos value: i32) -> i32 { return value; }
    ";

#[track_caller]
fn assert_errors(source: &str, expected: &[(DiagnosticKind, &str)]) {
    assert_source_errors(&format!("{DECLARATIONS}{source}"), expected, source);
}

/// Callable types whose contracts need a constant, a call, an index, an operator or the contract of another type.
const TYPES: [&str; 8] = [
    "func(pos value: i32) requires(value > 0)",
    "func(pos value: i32) -> i32 ensures(result > 0)",
    "func(pos value: i32) requires(value > LIMIT)",
    "func(pos value: i32) requires(value > unchanged(LIMIT))",
    "func(pos value: &[i32; 3]) requires(value[0] > 1)",
    "func(pos value: &[i32; LENGTH]) requires(value[0] > 1)",
    "func(pos value: &Point) requires(value == value)",
    "func(pos call: func(pos value: i32) requires(value > 0)) requires(true)",
];

#[test]
fn a_constraint_names_a_callable_type_with_a_contract() {
    for ty in TYPES {
        for source in [
            format!("func f<T>(pos value: &T) with(T: Accepts<{ty}>) {{}}"),
            format!("func f<T>(pos value: &T) with(T == {ty}) {{}}"),
            format!("struct Holder<T> with(T: Accepts<{ty}>) {{ value: T; }}"),
            format!("trait Other<T> with(T: Accepts<{ty}>) {{ func run(); }}"),
            format!("struct Holder<T> {{ value: T; }} impl Holder<T>(Accepts<T>) with(T: Accepts<{ty}>) {{}}"),
        ] {
            assert_errors(&source, &[]);
        }
    }
}

#[test]
fn a_contract_in_a_constraint_reads_the_generic_parameters() {
    assert_errors(
        "func f<T, const N: i32>(pos value: &T) with(T: Accepts<func(pos value: i32) requires(value < N)>) {}",
        &[],
    );

    assert_errors(
        "func f<T>(pos value: &T) with(T: Accepts<func(pos value: i32) requires(value > missing)>) {}",
        &[(DiagnosticKind::BindingUnresolvedName, "missing")],
    );

    // The constraints hold for the type that the contract is a part of, so the contract can't rely on them.
    assert_errors(
        "func f<T>(pos value: &T) with(T: Equatable<T>, T: Accepts<func(pos value: T) requires(value == value)>) {}",
        &[(DiagnosticKind::CheckingTypeLacksTrait, "value == value")],
    );
}

#[test]
fn an_implementation_header_names_a_callable_type_with_a_contract() {
    for ty in TYPES {
        assert_errors(&format!("impl Sink(Accepts<{ty}>) {{}}"), &[]);
    }

    for ty in [
        // The length is an inferred parameter, and the contract uses it.
        "func(pos value: &[i32; N]) requires(N > 0)",
        "func(pos value: Point(Source).Item) requires(value[1] > 0)",
    ] {
        assert_errors(&format!("impl Sink(Accepts<{ty}>) {{}}"), &[]);
    }
}

#[test]
fn a_contract_reads_inputs_with_computed_types() {
    for (ty, constraint) in [
        ("[i32; 2 + 1]", ""),
        ("&[i32; 2 + 1]", ""),
        ("&[i32; LENGTH]", ""),
        ("Point(Source).Item", ""),
        ("&[T(Source).Item; 2]", "with(T: Source, T(Source).Item == i32)"),
    ] {
        let parameters = if constraint.is_empty() {
            ""
        } else {
            "<T>"
        };

        assert_errors(
            &format!("func f{parameters}(pos call: func(pos value: {ty}) requires(value[1] > 0)) {constraint} {{}}"),
            &[],
        );
    }

    assert_errors(
        "func f() { let call = lambda(value: &[i32; LENGTH]) requires(value[0] > 1) {}; }",
        &[],
    );
}

#[test]
fn an_implementation_for_another_contract_does_not_apply() {
    let uses = |implemented: &str, needed: &str| {
        format!(
            "impl Sink(Accepts<{implemented}>) {{}}
            func needs<T>(pos value: &T) with(T: Accepts<{needed}>) {{}}
            func f(pos sink: &Sink) {{ needs(sink); }}"
        )
    };

    let plain = "func(pos value: i32)";
    let positive = "func(pos value: i32) requires(value > 0)";
    let limited = "func(pos value: i32) requires(value > LIMIT)";
    let above_seven = "func(pos value: i32) requires(value > 7)";
    let equal = "func(pos value: &Point) requires(value == value)";

    for (implemented, needed) in [
        (plain, plain),
        (positive, positive),
        (limited, above_seven),
        (above_seven, limited),
        (equal, equal),
    ] {
        assert_errors(&uses(implemented, needed), &[]);
    }

    for (implemented, needed) in [
        (plain, positive),
        (positive, plain),
        (positive, above_seven),
        (limited, positive),
        (
            "func(pos left: &i32, pos right: &i32) -> &i32 borrows(left)",
            "func(pos left: &i32, pos right: &i32) -> &i32 borrows(right)",
        ),
    ] {
        assert_errors(
            &uses(implemented, needed),
            &[(DiagnosticKind::CheckingTypeLacksTrait, "needs(sink)")],
        );
    }
}

#[test]
fn a_callback_keeps_its_requirement_through_a_generic_call() {
    // The implementation calls the callback with 1, which its contract forbids.
    assert_errors(
        "trait Runs<T> { func run(pos call: T); }
        impl Sink(Runs<func(pos value: i32)>) { func run(pos call: func(pos value: i32)) { call(1); } }
        func forward<U, T>(pos runner: &T, pos call: U) with(T: Runs<U>) { runner.run(call); }
        func f(pos sink: &Sink, pos call: func(pos value: i32) requires(value > 7)) { forward(sink, call); }",
        &[(DiagnosticKind::CheckingTypeLacksTrait, "forward(sink, call)")],
    );
}

#[test]
fn a_function_with_another_parameter_name_than_its_place_is_explained() {
    let declarations = "module app;
        callable Entry<State, T> = func(pos state: State) -> T;
        func start<State, T>(pos entry: Entry<State, T>, pos state: State) -> T { return entry(state); }
        func double(pos value: i32) -> i32 { return value; }
        func same_name(pos state: i32) -> i32 { return state; }
        func two(pos value: i32, pos other: i32) -> i32 { return value; }";

    for (body, notes) in [
        ("_ = start(double, 1);", &[DiagnosticNoteKind::UseExpectedParameterName][..]),
        (
            "let entry: Entry<i32, i32> = double; _ = entry;",
            &[DiagnosticNoteKind::UseExpectedParameterName],
        ),
        ("let entry: Entry<i32, i32> = two; _ = entry;", &[]),
    ] {
        let compilation = compilation(&format!("{declarations} func check() {{ {body} }}"));

        let [error] = compilation.check_diagnostics().errors().collect::<Vec<_>>()[..] else {
            panic!("{body} has one error: {:#?}", compilation.check_diagnostics());
        };

        assert_eq!(error.kind(), DiagnosticKind::CheckingIncompatibleExpressionType, "{body}");

        let found = error.notes().iter().map(|note| note.kind()).collect::<Vec<_>>();

        assert_eq!(found, notes, "{body}");
    }

    for body in [
        "_ = start(same_name, 1);",
        "_ = start(lambda(pos state: i32) -> i32 { return double(state); }, 1);",
    ] {
        assert_source_errors(&format!("{declarations} func check() {{ {body} }}"), &[], body);
    }
}
