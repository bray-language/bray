//! Calls whose receiver is the result of another call.

use bray_diagnostics::DiagnosticKind;

use crate::test_support::compilation;

const DECLARATIONS: &str = "
    module app;

    struct Text
    {
        size: usize;

        func words() -> Words { return Words { count = self.size }; }
    }

    struct Words
    {
        count: usize;

        func skip(pos count: usize) -> Words { return Words { count = self.count ^ count }; }

        func paired_with<T>(pos other: T) -> Pair<T>
            with(T: Copyable)
        {
            return Pair<T> { words = self.count, other = other };
        }

        func join_number(pos number: usize) -> Text { return Text { size = self.count ^ number }; }

        func join_flag(pos flag: bool) -> Pair<bool> { return Pair<bool> { words = self.count, other = flag }; }

        overload join = { join_number, join_flag }

        async func load() -> Text { return Text { size = self.count }; }
    }

    @parts(Copyable)
    struct Pair<T>
    {
        words: usize;
        other: T;

        func second() -> T
            with(T: Copyable)
        {
            return self.other;
        }

        func first() -> Words { return Words { count = self.words }; }
    }
";

fn errors(function: &str) -> Vec<DiagnosticKind> {
    compilation(&format!("{DECLARATIONS}\n{function}"))
        .check_diagnostics()
        .iter()
        .map(|diagnostic| diagnostic.kind())
        .collect()
}

#[test]
fn a_chain_goes_through_different_types() {
    assert_eq!(
        errors("func run(pos text: &Text) -> usize { return text.words().skip(1).skip(2).count; }"),
        []
    );
}

#[test]
fn a_chain_goes_through_generic_and_overloaded_methods() {
    assert_eq!(
        errors(
            "func run(pos text: &Text) -> u8
             {
                 let small: u8 = 7;

                 return text.words().join(1).words().paired_with(small).first().join(true).first().paired_with(small).second();
             }"
        ),
        []
    );
}

#[test]
fn a_chain_goes_through_awaited_calls() {
    assert_eq!(
        errors(
            "async func run(pos words: &Words) -> usize
             {
                 let text = await words.skip(1).load();

                 return text.words().skip(2).count;
             }"
        ),
        []
    );
}

#[test]
fn a_future_has_no_members_of_its_result() {
    assert_eq!(
        errors("async func run(pos words: &Words) -> usize { return words.skip(1).load().words().count; }"),
        [DiagnosticKind::BindingUnresolvedName]
    );
}

#[test]
fn an_unknown_method_in_a_chain_is_one_error() {
    assert_eq!(
        errors("func run(pos text: &Text) -> usize { return text.words().leave_out(1).skip(2).skip(3).count; }"),
        [DiagnosticKind::BindingUnresolvedName]
    );
}

#[test]
fn a_wrong_argument_in_a_chain_is_one_error() {
    assert_eq!(
        errors("func run(pos text: &Text) -> usize { return text.words().skip(true).skip(2).skip(3).count; }"),
        [DiagnosticKind::CheckingIncompatibleExpressionType]
    );
}
