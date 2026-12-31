//! What a generic body needs from its arguments, checked for a call from another package.

use bray_diagnostics::DiagnosticKind;

use super::fixtures::{compilation, execution_consumer, export, implementation_dependency, memory_library_compilation};
use crate::test_support::compilation_with_dependencies;

const PROVIDER: &str = r#"
    module tools;

    func keep<T>(pos value: T?) with(disposable<T>()) {}

    public func local<T>(pos value: &T) with(disposable<T>()) { let copy: T? = none; }

    public func through_private<T>(pos value: &T) with(disposable<T>()) { hidden(value); }

    func hidden<T>(pos value: &T) with(disposable<T>()) { keep<T>(none); }

    public func in_lambda<T>(pos value: &T) with(disposable<T>()) { let call = lambda(pos inner: T?) {}; }

    public func counted<const N: usize>() -> usize
    {
        const REST: usize = 8 / N;

        return REST;
    }

    public func borrowed<T>(pos value: &T) { let shared = value; let nested: (&T)? = none; }
"#;

/// Returns the errors of a program that uses the functions of the other package.
fn errors(body: &str) -> Vec<DiagnosticKind> {
    let provider = compilation(PROVIDER);

    assert!(!provider.check_diagnostics().has_errors(), "{:?}", provider.check_diagnostics());

    let consumer = execution_consumer(
        &provider,
        &format!("module app; using example.package.tools; func run(pos bytes: &[u8], pos number: &u8) {{ {body} }}"),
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
    ] {
        assert_eq!(errors(body), [expected], "{body}");
    }
}

#[test]
fn a_call_that_the_body_in_another_package_can_run_is_accepted() {
    for body in [
        "example.package.tools.local(number);",
        "example.package.tools.through_private(number);",
        "example.package.tools.in_lambda(number);",
        "_ = example.package.tools.counted<2>();",
        "example.package.tools.borrowed(bytes);",
    ] {
        assert_eq!(errors(body), [], "{body}");
    }
}

#[test]
fn a_generic_body_that_measures_a_type_cannot_get_a_slice() {
    let library = memory_library_compilation([]);

    for query in [
        "size_of<T>()",
        "align_of<T>()",
        "stride_of<T>()",
        "layout_of<T>(count = 1)",
    ] {
        let consumer = execution_consumer(
            &library,
            &format!(
                "module app; using std.memory;
                func measure<T>() {{ _ = std.memory.{query}; }}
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
