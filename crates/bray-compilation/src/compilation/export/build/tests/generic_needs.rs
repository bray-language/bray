//! What a generic body needs from its arguments, checked for a call from another package.

use bray_diagnostics::DiagnosticKind;

use super::fixtures::{compilation, execution_consumer, export, implementation_dependency};
use crate::test_support::compilation_with_dependencies;

const PROVIDER: &str = r#"
    module tools;

    func keep<T>(pos value: T?) with(disposable<T>()) {}

    public func local<T>(pos value: &T) with(disposable<T>()) { let copy: T? = none; }

    public func through_private<T>(pos value: &T) with(disposable<T>()) { hidden(value); }

    func hidden<T>(pos value: &T) with(disposable<T>()) { keep<T>(none); }

    public func fixed_argument<T>(pos value: &T) { hold_first<[u8], T>(value); }

    func hold_first<A, B>(pos value: &B) { hold_borrowed<A>(); }

    func hold_borrowed<A>() { let pointer: (&A)? = none; held<A>(); }

    func held<A>() { let kept: [A; 0]? = none; }

    public func wrapped<T>(pos value: &T) { in_slot<T>(); }

    func in_slot<T>() { let slot: Slot<T>? = none; }

    struct Slot<T> { value: T; }

    public func repeated<T>(pos value: &T) { again<T>(3); }

    func again<T>(pos count: u8) { let kept: [T; 0]? = none; if count > 0 { again<(T,)>(count - 1); again<T>(count - 1); } }

    public trait Small {}

    public struct Limited<T> with(T: Small) { value: T; func peek() { let kept: Limited<T>? = none; } }

    public func limited<T>(pos value: &T) with(T: Small) { let kept: Limited<T>? = none; }

    public func ended<T>(pos value: &T) { let guard: Guard<T> = { value = value }; }

    struct Guard<T>
    {
        value: &T;

        destruct() { held<T>(); }
    }

    public func passed_on<const N: usize>() -> usize { return divided<8 / N>(); }

    func divided<const N: usize>() -> usize { return N; }

    public func in_lambda<T>(pos value: &T) with(disposable<T>()) { let call = lambda(pos inner: T?) {}; }

    public func counted<const N: usize>() -> usize
    {
        const REST: usize = 8 / N;

        return REST;
    }

    public func borrowed<T>(pos value: &T) { let shared = value; let nested: (&T)? = none; }

    public func addressed<T>(pos value: &T) { let pointer: DataPointer<T>? = none; }
"#;

/// Returns the errors of a program that uses the functions of the other package.
fn errors(body: &str) -> Vec<DiagnosticKind> {
    let provider = compilation(PROVIDER);

    assert!(!provider.check_diagnostics().has_errors(), "{:?}", provider.check_diagnostics());

    let consumer = execution_consumer(
        &provider,
        &format!(
            "module app; using example.package.tools; struct File;
            func run(pos bytes: &[u8], pos number: &u8, pos file: &File) {{ {body} }}"
        ),
    );

    consumer.check_diagnostics().errors().map(|error| error.kind()).collect()
}

#[test]
fn a_call_that_the_body_in_another_package_cannot_run_is_an_error() {
    for (body, expected) in [
        ("example.package.tools.local(bytes);", DiagnosticKind::CheckingInvalidStoredType),
        (
            "example.package.tools.through_private(bytes);",
            DiagnosticKind::CheckingInvalidStoredType,
        ),
        (
            "example.package.tools.in_lambda(bytes);",
            DiagnosticKind::CheckingInvalidStoredType,
        ),
        (
            "_ = example.package.tools.counted<0>();",
            DiagnosticKind::CheckingConstantDivisionByZero,
        ),
        (
            "_ = example.package.tools.passed_on<0>();",
            DiagnosticKind::CheckingConstantDivisionByZero,
        ),
        (
            "example.package.tools.wrapped(bytes);",
            DiagnosticKind::CheckingInvalidStoredType,
        ),
        (
            "example.package.tools.repeated(bytes);",
            DiagnosticKind::CheckingInvalidStoredType,
        ),
        ("example.package.tools.wrapped(file);", DiagnosticKind::CheckingInvalidStoredType),
        (
            "example.package.tools.addressed(bytes);",
            DiagnosticKind::CheckingInvalidStoredType,
        ),
        ("example.package.tools.ended(bytes);", DiagnosticKind::CheckingInvalidStoredType),
        ("example.package.tools.limited(bytes);", DiagnosticKind::CheckingTypeLacksTrait),
        (
            "let call = lambda(pos value: &example.package.tools.Limited<[u8]>) { value.peek(); };",
            DiagnosticKind::CheckingGenericTypeConstraintUnsatisfied,
        ),
        (
            "example.package.tools.fixed_argument(number);",
            DiagnosticKind::CheckingInvalidStoredType,
        ),
    ] {
        assert_eq!(errors(body), [expected], "{body}");
    }
}

#[test]
fn a_call_that_the_body_in_another_package_can_run_is_accepted() {
    for body in [
        "example.package.tools.local(number);",
        "example.package.tools.addressed(file);",
        "example.package.tools.through_private(number);",
        "example.package.tools.in_lambda(number);",
        "_ = example.package.tools.counted<2>();",
        "_ = example.package.tools.passed_on<2>();",
        "example.package.tools.wrapped(number);",
        "example.package.tools.repeated(number);",
        "example.package.tools.ended(number);",
        "example.package.tools.borrowed(bytes);",
    ] {
        assert_eq!(errors(body), [], "{body}");
    }
}

#[test]
fn a_generic_body_that_measures_a_type_cannot_get_a_slice() {
    let library = crate::test_support::core_library_with("module app;");

    for query in [
        "size_of<T>()",
        "align_of<T>()",
        "stride_of<T>()",
        "layout_of<T>(count = 1)",
    ] {
        let consumer = execution_consumer(
            &library,
            &format!(
                "module app; using core.memory;
                func measure<T>() {{ _ = core.memory.{query}; }}
                func run() {{ measure<[u8]>(); measure<u8>(); }}"
            ),
        );

        let errors = consumer
            .check_diagnostics()
            .errors()
            .map(|error| error.kind())
            .collect::<Vec<_>>();

        assert_eq!(errors, [DiagnosticKind::CheckingInvalidStoredType], "{query}");
    }
}

#[test]
fn a_predicate_of_another_package_can_hold_code() {
    let provider = compilation(
        "module tools;

        public trait Sized { const SIZE: usize; }

        public const func holds(pos test: const func() -> bool) -> bool { return test(); }

        public func large<T>() with(T: Sized, holds(const lambda() -> bool { return T.SIZE > 5; })) {}

        public struct Large<const N: usize> with(holds(const lambda() -> bool { return N > 5; })) { value: u8; }

        public func fill<const N: usize>(
            pos bytes: &[u8; { let get = const lambda() -> usize { return N; }; yield get(); }]
        ) {}",
    );

    assert!(!provider.check_diagnostics().has_errors(), "{:?}", provider.check_diagnostics());

    for (size, valid) in [(6, true), (5, false)] {
        for body in [
            "example.package.tools.large<Text>();".to_owned(),
            format!("let large: example.package.tools.Large<{size}> = {{ value = 1 }};"),
        ] {
            let consumer = compilation_with_dependencies(
                &format!(
                    "module app;
                    using example.package.tools;
                    using example.package.tools.Sized;
                    struct Text {{}}
                    impl Text(example.package.tools.Sized) {{ const SIZE: usize = {size}; }}
                    func run() {{ let bytes: [u8; 3] = [0; 3]; example.package.tools.fill<3>(&bytes); {body} }}"
                ),
                [implementation_dependency(export(&provider))],
            );

            assert_eq!(
                !consumer.check_diagnostics().has_errors(),
                valid,
                "{body}: {:?}",
                consumer.check_diagnostics()
            );
        }
    }
}
