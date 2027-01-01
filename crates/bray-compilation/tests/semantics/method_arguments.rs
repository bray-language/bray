use bray_diagnostics::{DiagnosticKind, DiagnosticNoteKind};

use super::support::fixtures::source_errors;
use crate::test_support::compilation;

/// Traits that a type implements several times. The result of each method tells which implementation a call selected.
const DECLARATIONS: &str = "
    module app;

    struct First {}
    struct Second {}
    struct Third {}

    trait Combine<T, R>
    {
        func combine(pos other: &T) -> R;

        func again(pos other: &T) -> R { return self.combine(other); }

        func both<U>(pos other: &T, pos extra: &U) -> R { return self.combine(other); }
    }

    impl NumberCombine = i32(Combine<i32, First>) { func combine(pos other: &i32) -> First { return First {}; } }
    impl BorrowCombine = &i32(Combine<&i32, Second>) { func combine(pos other: &(&i32)) -> Second { return Second {}; } }
    impl MixedCombine = i32(Combine<bool, Third>) { func combine(pos other: &bool) -> Third { return Third {}; } }

    overload i32(Combine) = { NumberCombine, MixedCombine, }

    trait Left { func take(pos value: i32) -> First; }
    trait Right { func take(pos value: bool) -> Second; }

    struct Holder {}

    impl HolderLeft = Holder(Left) { func take(pos value: i32) -> First { return First {}; } }
    impl HolderRight = Holder(Right) { func take(pos value: bool) -> Second { return Second {}; } }

    trait Maker<T> { static func make(pos value: T) -> T; }

    impl HolderNumber = Holder(Maker<i32>) { static func make(pos value: i32) -> i32 { return value; } }
    impl HolderFlag = Holder(Maker<bool>) { static func make(pos value: bool) -> bool { return value; } }

    overload Holder(Maker) = { HolderNumber, HolderFlag, }

    trait Named { func call(pos value: i32, named: i32 = 1) -> First; }
    trait Other { func call(pos value: i32, other: i32) -> Second; }

    impl HolderNamed = Holder(Named) { func call(pos value: i32, named: i32 = 1) -> First { return First {}; } }
    impl HolderOther = Holder(Other) { func call(pos value: i32, other: i32) -> Second { return Second {}; } }
";

fn errors(statement: &str) -> Vec<(DiagnosticKind, String)> {
    source_errors(&format!(
        "{DECLARATIONS}
         func caller(pos left: &i32, pos right: &i32, pos number: i32, pos flag: bool, pos holder: Holder) {{ {statement} }}"
    ))
}

fn generic_errors(constraints: &str, statement: &str) -> Vec<(DiagnosticKind, String)> {
    source_errors(&format!(
        "{DECLARATIONS}
         func caller<P>(pos value: &P, pos number: i32, pos flag: bool) with({constraints}) {{ {statement} }}"
    ))
}

#[test]
fn the_arguments_of_a_method_call_select_the_implementation() {
    for statement in [
        "let result: First = left.combine(right);",
        "let result: Second = left.combine(&right);",
        "let result: First = left.combine(&number);",
        "let result: First = left.combine(&1);",
        "let result: Third = left.combine(&flag);",
        "let result: Third = left.combine(&true);",
        "let result: First = number.combine(right);",
        "let result: Third = number.combine(&(1 == number));",
        // Both implementations take the body from the trait.
        "let result: First = left.again(right);",
        "let result: Second = left.again(&right);",
        "let result: Third = left.again(&flag);",
        // A method with a generic parameter of its own.
        "let result: First = left.both(right, &1);",
        "let result: Second = left.both(&right, &flag);",
        "let result: Third = left.both(&flag, right);",
        "let result: Third = left.both<bool>(&flag, &true);",
        // Different traits provide the methods.
        "let result: First = holder.take(1);",
        "let result: Second = holder.take(flag);",
        "let result: First = (&holder).take(number);",
        // The type itself is the receiver.
        "let result: i32 = Holder.make(1);",
        "let result: bool = Holder.make(flag);",
        // The names of the arguments select the implementation too.
        "let result: First = holder.call(1, named = 2);",
        "let result: Second = holder.call(1, other = 2);",
        // Only one of the implementations has a default for the missing argument.
        "let result: First = holder.call(1);",
        // The selected implementation decides the type of the call.
        "let result = left.combine(right); let copy: First = result;",
        "holder.take({ yield 1; }); holder.take(if flag { yield true; } else { yield false; });",
    ] {
        assert_eq!(errors(statement), [], "{statement}");
    }
}

#[test]
fn a_method_call_that_no_single_implementation_takes_is_rejected() {
    for (statement, kind, place) in [
        (
            "holder.take(1.5);",
            DiagnosticKind::CheckingIncompatibleCandidate,
            "holder.take(1.5)",
        ),
        (
            "left.combine(&1.5);",
            DiagnosticKind::CheckingIncompatibleCandidate,
            "left.combine(&1.5)",
        ),
        ("holder.take();", DiagnosticKind::CheckingIncompatibleCandidate, "holder.take()"),
        // Nothing calls the method.
        ("let method = holder.take;", DiagnosticKind::CheckingCallRequired, "holder.take"),
        ("let make = Holder.make;", DiagnosticKind::BindingAmbiguousName, "Holder.make"),
        // The expected type doesn't select an implementation.
        (
            "let result: Second = holder.take(1);",
            DiagnosticKind::CheckingIncompatibleExpressionType,
            "holder.take(1)",
        ),
    ] {
        assert_eq!(errors(statement), [(kind, place.to_owned())], "{statement}");
    }
}

#[test]
fn the_arguments_of_a_method_call_select_the_constraint() {
    let same = "P: Combine<i32, First>, P: Combine<bool, Second>";
    let different = "P: Left, P: Right";

    for (constraints, statement) in [
        (same, "let result: First = value.combine(&number);"),
        (same, "let result: Second = value.combine(&flag);"),
        (same, "let result: Second = value.again(&true);"),
        (same, "let result: First = value.both(&1, &flag);"),
        (different, "let result: First = value.take(number);"),
        (different, "let result: Second = value.take(flag);"),
    ] {
        assert_eq!(generic_errors(constraints, statement), [], "{statement}");
    }

    assert_eq!(
        generic_errors("P: Combine<i32, First>, P: Combine<i32, Second>", "value.combine(&number);"),
        [(DiagnosticKind::CheckingAmbiguousCandidate, "value.combine(&number)".to_owned())]
    );
}

#[test]
fn a_call_can_not_select_an_implementation_with_an_undetermined_parameter() {
    for (returned, limit) in [
        ("N", "func limit(pos value: i32) -> i32 { return N; }"),
        ("LIMIT", ""),
    ] {
        let source = |statement: &str| {
            source_errors(&format!(
                "module app;
                 struct Holder {{}}
                 trait Limited<const LIMIT: i32> {{ func limit(pos value: i32) -> i32 {{ return LIMIT; }} }}
                 trait Flagged {{ func limit(pos value: bool) -> i32; }}
                 impl Holder(Limited<N>) {{ {limit} }}
                 impl Holder(Flagged) {{ func limit(pos value: bool) -> i32 {{ return 1; }} }}
                 func caller(pos holder: Holder) {{ {statement} }}"
            ))
        };

        assert_eq!(source("let result: i32 = holder.limit(true);"), [], "{returned}");

        assert_eq!(
            source("let result: i32 = holder.limit(1);"),
            [(
                DiagnosticKind::CheckingUndeterminedImplementationParameter,
                "holder.limit".to_owned()
            )],
            "{returned}"
        );
    }
}

#[test]
fn only_a_body_from_the_trait_asks_for_a_refinement() {
    for (declarations, note) in [
        ("impl Holder(Numbers) {}", DiagnosticNoteKind::RequirePresentTraitResult),
        (
            "impl Holder(Numbers) { func find(pos value: i32) -> i32? { return none; } }",
            DiagnosticNoteKind::UsePresentValue,
        ),
    ] {
        let source = format!(
            "module app;
             struct Holder {{}}
             trait Flags {{ func find(pos value: bool) -> i32? {{ return none; }} }}
             trait Numbers {{ func find(pos value: i32) -> i32? {{ return none; }} }}
             impl Holder(Flags) {{}}
             {declarations}
             func caller(pos holder: Holder) {{ let result: i32 = holder.find(1); }}"
        );

        let compilation = compilation(&source);
        let diagnostics = compilation.check_diagnostics();

        let [error] = diagnostics.iter().collect::<Vec<_>>()[..] else {
            panic!("the call has one error: {diagnostics:?}");
        };

        let notes = error.notes().iter().map(|note| note.kind()).collect::<Vec<_>>();

        assert_eq!(notes, [note], "{declarations}: {error:?}");
    }
}
