use bray_diagnostics::DiagnosticKind;
use bray_testing::assert_goal_state_diagnostic_outcome;

use super::fixtures::{compilation, execution_consumer};

const API: &str = r#"
    module api;

    trait Source { type Item; }
    trait Wrapped<V> { func item(pos value: V) -> V; }

    struct Numbers {}
    struct Plain {}
    struct Reader<T> { value: T; }

    impl NumbersSource = Numbers(Source) { type Item = i32; }

    impl PlainWrapped = Plain(Wrapped<Numbers(Source).Item>)
    {
        func item(pos value: i32) -> i32 { return value; }
    }

    impl ReaderWrapped = Reader<T>(Wrapped<T(Source).Item>)
        with(T: Source)
    {
        func item(pos value: T(Source).Item) -> T(Source).Item { return value; }
    }

    impl Reader<Numbers(Source).Item>
    {
        func number() -> i32 { return self.value; }
    }
"#;

#[test]
fn an_implementation_of_another_package_can_name_type_members_in_its_header() {
    let provider = compilation(API);

    for (declarations, expected) in [
        ("func f(pos plain: &api.Plain) -> i32 { return plain.item(1); }", None),
        (
            "func f(pos reader: &api.Reader<api.Numbers>) -> i32 { return reader.item(1); }",
            None,
        ),
        ("func f(pos reader: &api.Reader<i32>) -> i32 { return reader.number(); }", None),
        (
            "struct Letters {}
             impl Letters(api.Source) { type Item = u8; }
             func f(pos reader: &api.Reader<Letters>) -> u8 { return reader.item(1); }",
            None,
        ),
        (
            "func wraps<T>(pos value: &T) with(T: api.Wrapped<u8>) {}
             func f(pos plain: &api.Plain) { wraps(plain); }",
            Some(DiagnosticKind::CheckingNoApplicableCandidate),
        ),
    ] {
        let consumer = execution_consumer(
            &provider,
            &format!(
                "module app;
                 using example.package.api;
                 using example.package.api.NumbersSource;
                 using example.package.api.PlainWrapped;
                 using example.package.api.ReaderWrapped;
                 {}",
                declarations.replace("api.", "example.package.api.")
            ),
        );

        assert_goal_state_diagnostic_outcome(consumer.check_diagnostics(), expected, declarations);
    }
}
