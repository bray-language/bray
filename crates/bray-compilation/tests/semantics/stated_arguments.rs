use bray_diagnostics::DiagnosticKind;

use super::support::fixtures::source_errors;

/// Checks that a function that runs one of the statements has no error.
fn assert_correct(statements: &[&str]) {
    let wrong = statements
        .iter()
        .map(|statement| (*statement, errors(statement)))
        .filter(|(_, errors)| !errors.is_empty())
        .collect::<Vec<_>>();

    assert_eq!(wrong, []);
}

/// Returns the errors of a function that runs `statement` with callables whose type equalities state what the elements
/// of their arguments are.
fn errors(statement: &str) -> Vec<(DiagnosticKind, String)> {
    source_errors(&format!(
        "module app;

        struct Bag<T> {{
            value: T?;

            static func from<I>(pos values: I) -> Self
                with(
                    I: Iterable,
                    I(Iterable).Element == T,
                    I(Iterable).Cursor: IndependentIterator,
                    disposable<I(Iterable).Cursor>()
                )
            {{
                for value in move values {{ return {{ value = value }}; }}

                return {{ value = none }};
            }}
        }}

        func add_values<T, I>(pos to: &mut T, pos values: I)
            with(
                I: Iterable,
                I(Iterable).Element == T,
                I(Iterable).Cursor: IndependentIterator,
                disposable<I(Iterable).Cursor>(),
                disposable<T>()
            )
        {{
            for value in move values {{ to.* = value; }}
        }}

        func add_copies<T, I>(pos to: &mut T, pos values: I)
            with(T: Copyable, I: Iterable, I(Iterable).Element == &T, disposable<I(Iterable).Cursor>())
        {{
            for value in move values {{ to.* = value.*; }}
        }}

        overload add = {{ add_values, add_copies }}

        func sized<const N: usize>(pos values: [u64; N], pos other: [u64; N]) -> usize {{ return N; }}
        func kept<I>(pos values: I) -> I {{ return values; }}
        func identity<T>(pos value: T) -> T {{ return value; }}

        func main() {{
            let mut number: u64 = 0;
            let mut pair: (u8, r32) = (0, 0.0);
            let mut maybe: u16? = none;
            let known: u64 = 4;
            let small: u8 = 4;

            {statement}
        }}"
    ))
}

#[test]
fn a_type_equality_gives_literals_their_types() {
    assert_correct(&[
        "let bag: Bag<u64> = Bag<u64>.from([1, 2, 3]);",
        "let bag: Bag<u64> = Bag<u64>.from([1; 4]);",
        "let bag: Bag<u64> = Bag<u64>.from(0..3);",
        "let bag: Bag<u64> = Bag<u64>.from([known, 2 * 3, 7]);",
        "let bag: Bag<u64> = Bag<u64>.from(if known > 2 { yield [1, 2]; } else { yield [3, 4]; });",
        "let bag: Bag<(u8, r32)> = Bag<(u8, r32)>.from([(1, 2.0), (small, 3.0)]);",
        "let bag: Bag<u16?> = Bag<u16?>.from([1, none]);",
        "let bag: Bag<[u8; 2]> = Bag<[u8; 2]>.from([[1, 2], [3, 4]]);",
        // The other arguments select the element type.
        "add_values(&mut number, [1, 2, 3]);",
        "add_values(&mut pair, [(1, 2.0)]);",
        "add_values(&mut maybe, [none, 1]);",
        "add_copies(&mut number, &[1, 2, 3]);",
        // Only one arm can take an array of numbers, and only the other one a borrow of it.
        "add(&mut number, [1, 2, 3]);",
        "add(&mut number, 0..3);",
        "add(&mut number, &[1, 2, 3]);",
        // The type of the elements is known although the length is not.
        "let length: usize = sized([1, 2, 3], [4, 5, 6]);",
    ]);
}

#[test]
fn literals_that_no_type_equality_is_about_have_their_default_types() {
    assert_correct(&[
        "let values: [i32; 3] = kept([1, 2, 3]);",
        "let values: Range<i32> = kept(0..3);",
    ]);
}

#[test]
fn a_literal_that_cannot_have_the_stated_type_has_an_error() {
    for (statement, kind, text) in [
        (
            "let bag: Bag<u64> = Bag<u64>.from([1.5]);",
            DiagnosticKind::CheckingNoApplicableCandidate,
            "Bag<u64>.from([1.5])",
        ),
        (
            "let bag: Bag<u8> = Bag<u8>.from([1, 300]);",
            DiagnosticKind::CheckingConstantLiteralNotRepresentable,
            "300",
        ),
        (
            "let length: usize = sized([1, 2, 3], [4, 5]);",
            DiagnosticKind::CheckingIncompatibleExpressionType,
            "[4, 5]",
        ),
    ] {
        assert_eq!(errors(statement), [(kind, text.to_owned())], "{statement}");
    }
}

#[test]
fn a_comparison_reads_through_a_borrow_that_a_call_gives() {
    assert_correct(&[
        "let is_same: bool = identity(&known) == known * 2;",
        "let is_same: bool = known * 2 == identity(&known);",
        "let is_less: bool = identity(&known) < 7;",
        "let is_less: bool = identity(&known) < known;",
    ]);
}
