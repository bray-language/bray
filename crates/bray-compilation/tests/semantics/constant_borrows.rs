use bray_diagnostics::DiagnosticKind;

use super::support::fixtures::source_errors;

const DECLARATIONS: &str = r#"
module app;

@parts(Copyable)
struct Point { x: i32; y: i32; }
struct Plain { x: i32; }
struct Ends { x: i32; destruct() {} }
struct EndsAfter<T> { value: T?; destruct() {} }
struct View { mut text: &string; }
union Shape { Empty; Circle(radius: i32); }

trait Limited { const MOST: i32; }
impl Point(Limited) { const MOST: i32 = 9; }

const WORD: string = "text";
const LIMIT: i32 = 7;
const ORIGIN: Point = { x = 1, y = 2 };
const TABLE: [i32; 3] = [4, 5, 6];

func give() -> i32 { return 5; }
const func echo(pos x: i32) -> i32 executes(total) { return x; }
"#;

fn errors(function: &str) -> Vec<(DiagnosticKind, String)> {
    source_errors(&format!("{DECLARATIONS}\n{function}\n"))
}

#[test]
fn a_shared_borrow_of_a_constant_value_lasts_as_long_as_the_program() {
    for function in [
        "func check() -> &i32 { return &5; }",
        "func check() -> &i32 { return &-5; }",
        "func check() -> &string { return &\"text\"; }",
        "func check() -> &i32? { return &none; }",
        "func check() -> (&i32)? { return &5; }",
        "func check() -> &unit { return &{}; }",
        "func check() -> &string { return &WORD; }",
        "func check() -> &i32 { return &LIMIT; }",
        "func check() -> &i32 { let kept = &5; return kept; }",
        "func check() -> &(i32, string) { return &(1, \"one\"); }",
        "func check() -> &[i32] { return &[1, 2, 3][..]; }",
        "func check() -> &[i32; 64] { return &[0; 64]; }",
        "func check() -> &Point { return &ORIGIN; }",
        "func check() -> &Plain { return &Plain { x = 3 }; }",
        "func check() -> &Shape { return &Shape.Empty; }",
        "func check() -> &Shape { return &Shape.Circle(radius = 3); }",
        "func check() -> &i32 { return &(2 * 3 + LIMIT); }",
        "func check() -> &bool { return &(LIMIT > 3 && true); }",
        "func check() -> &u64 { return &(5 as u64); }",
        "func check<T>() -> &i32 with(T: Limited) { return &T(Limited).MOST; }",
        "func check<T>() -> &T? with(disposable<T>()) { return &none; }",
        "func check<T>() -> &[T?; 2] with(disposable<T>()) { return &[none, none]; }",
        "func check<const N: usize>() -> &usize { return &N; }",
        "func check<const N: usize>() -> &[i32; N] { return &[7; N]; }",
        "func check<const N: usize>() -> &(usize, i32) { return &(N, 3); }",
        "func check(pos holder: &mut View) { holder.text = &\"other\"; holder.text = &WORD; }",
    ] {
        assert_eq!(errors(function), [], "{function}");
    }
}

#[test]
fn a_borrowed_part_of_a_constant_value_lasts_as_long_as_the_program() {
    for function in [
        "func check() -> &i32 { return &ORIGIN.x; }",
        "func check() -> &i32 { return &TABLE[2]; }",
        "func check() -> &[i32] { return &TABLE[1..]; }",
        "func check() -> &i32 { return &(1, 2).0; }",
        "func check(pos index: usize) -> &i32 { return &TABLE[index]; }",
        "func check(pos start: usize) -> &[i32] { return &TABLE[start..]; }",
        "func check() -> (&i32)? { for value in &TABLE { if value.* > 4 { return value; } } return none; }",
    ] {
        assert_eq!(errors(function), [], "{function}");
    }
}

#[test]
fn a_borrow_of_any_other_new_value_ends_with_its_scope() {
    for function in [
        "func check() -> &mut i32 { return &mut 5; }",
        "func check() -> &mut [i32] { return &mut [1, 2][..]; }",
        "func check() -> &i32 { return &give(); }",
        "func check() -> &i32 { return &echo(5); }",
        "func check() -> &i32 { let x = 5; return &x; }",
        "func check() -> &i32 { let mut x = LIMIT; return &x; }",
        "func check() -> &i32 { return &{ yield 5; }; }",
        "func check() -> &Ends { return &Ends { x = 5 }; }",
        "func check<T>() -> &EndsAfter<T> with(disposable<T>()) { return &EndsAfter<T> { value = none }; }",
        "func check<T>() -> &(EndsAfter<T>, i32) with(disposable<T>()) { return &(EndsAfter<T> { value = none }, 1); }",
        "func check() -> &(&i32) { return &(&5); }",
        "func check() -> &(&i32, i32) { return &(&5, 3); }",
        "func check(pos x: i32) -> &i32 { return &(x + 1); }",
        "func check(pos x: i32) -> &Plain { return &Plain { x = x }; }",
        "func check(pos x: i32) -> &[i32] { return &[x, 1][..]; }",
        "func check() -> &i32 { match [1, 2] { case [first, second] { return &first; } } }",
    ] {
        let errors = errors(function);

        assert!(
            matches!(errors.as_slice(), [(DiagnosticKind::CheckingEscapingStorageDependency, _)]),
            "{function}: {errors:?}"
        );
    }
}

#[test]
fn a_borrowed_expression_whose_evaluation_can_fail_is_no_constant_value() {
    for function in [
        "func check() -> &i32 { return &(1 / 0); }",
        "func check<const N: usize>() -> &usize { return &(10 / N); }",
        "func check<const N: usize>() -> &usize { return &(N + 1); }",
    ] {
        let errors = errors(function);

        assert!(
            matches!(errors.as_slice(), [(DiagnosticKind::CheckingEscapingStorageDependency, _)]),
            "{function}: {errors:?}"
        );
    }

    // Code that never runs is allowed to fail.
    assert_eq!(
        errors("func check(pos run: bool) { if run { let kept = &(1 / 0); assert(kept.* == 0); } }"),
        []
    );
}
