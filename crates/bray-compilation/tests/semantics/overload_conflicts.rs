use bray_diagnostics::DiagnosticKind;

use super::support::fixtures::source_errors;

#[test]
fn arms_with_the_same_parameters_differ_by_their_static_constraints() {
    const ARMS: &str = "module app; \
        struct Pack<T, const N: usize> { internal elements: [T; N]; } \
        const func one<T>(pos value: &T) -> usize with(integer<T>()) { return 1; } \
        const func many<T, const N: usize>(pos value: &Pack<T, N>) -> usize with(integer<T>()) { return N; } \
        const func every<T>(pos value: &T) -> usize { return 0; } \
        const func only_shared<T>(pos value: &T) -> usize with(transferable<T>()) { return 0; }";

    let errors = |arms: &str| {
        source_errors(&format!(
            "{ARMS} overload count = {{ {arms} }} \
             func check(pos pack: Pack<u8, 4>) {{ let first: usize = count(&5); let second: usize = count(&pack); }}"
        ))
    };

    // A structure is never an integer.
    assert_eq!(errors("one, many"), []);

    // Some structures are transferable, and nothing separates the arm for every type.
    for arms in ["only_shared, many", "every, many"] {
        assert_eq!(
            errors(arms)
                .iter()
                .filter(|(kind, _)| *kind == DiagnosticKind::CheckingConflictingCallableOverloadSignature)
                .count(),
            2,
            "{arms}"
        );
    }
}

#[test]
fn an_arm_with_a_trait_constraint_conflicts_with_an_arm_for_a_type_that_has_the_trait() {
    for (item, subject, other, conflicts) in [
        ("&i32", "Flags", "&i32", true),
        ("&i32", "Plain", "&i32", false),
        // The member of an open type can be any type.
        ("&T(Source).Item", "Flags", "&bool", true),
        ("&T(Source).Item", "Flags", "&[Plain; 2]", true),
        ("&T(Source).Item", "Plain", "&bool", false),
    ] {
        let source = format!(
            "module app;
            trait Source {{ type Item; }}
            struct Flags {{ value: i32; }}
            struct Plain {{ value: i32; }}
            impl Flags(Source) {{ type Item = bool; }}
            func put_item<T>(pos source: &T, pos item: {item}) with(T: Source) {{}}
            func put_flag(pos source: &{subject}, pos item: {other}) {{}}
            overload put = {{ put_item, put_flag }}"
        );

        let conflict = |arm: &str| (DiagnosticKind::CheckingConflictingCallableOverloadSignature, arm.to_owned());

        let expected = if conflicts {
            vec![conflict("put_item"), conflict("put_flag")]
        } else {
            Vec::new()
        };

        assert_eq!(source_errors(&source), expected, "{source}");
    }
}

#[test]
fn an_arm_conflicts_when_a_parameter_can_equal_an_expression_of_itself() {
    let conflict = |arm: &str| (DiagnosticKind::CheckingConflictingCallableOverloadSignature, arm.to_owned());

    for (declarations, first, second) in [
        // `Wrap<i32>` has itself as the first parameter and `Wrap` of its member as the second one.
        (
            "trait Source { type Item; }
         struct Wrap<T> { value: T; }
         impl WrapSource = Wrap<T>(Source) { type Item = T; }",
            "<T>(pos left: &T, pos right: &T)",
            "<T>(pos left: &T, pos right: &Wrap<T(Source).Item>) with(T: Source)",
        ),
        // Zero is half of itself.
        (
            "struct Two<const A: usize, const B: usize> { value: u8; }",
            "<const N: usize>(pos value: &Two<N, N>)",
            "<const N: usize>(pos value: &Two<N, N / 2>)",
        ),
    ] {
        let source = format!(
            "module app; {declarations} func first{first} {{}} func second{second} {{}}
            overload both = {{ first, second }}"
        );

        assert_eq!(source_errors(&source), [conflict("first"), conflict("second")], "{source}");
    }

    // No type has a structure around itself as its value.
    let apart = "module app; struct Wrap<T> { value: T; }
        func first<T>(pos left: &T, pos right: &T) {}
        func second<T>(pos left: &T, pos right: &Wrap<T>) {}
        overload both = { first, second }";

    assert_eq!(source_errors(apart), []);
}

#[test]
fn arms_compare_parameters_that_stand_for_each_other() {
    let errors = |first: &str, second: &str| {
        source_errors(&format!(
            "module app; struct Wrap<T> {{ value: T; }} struct Two<const A: usize, const B: usize> {{ value: u8; }}
            func first{first} {{}} func second{second} {{}}
            overload both = {{ first, second }}"
        ))
    };

    // `A` is `Wrap<B>` and `B` is `Wrap<A>`, which no types are.
    for (first, second) in [
        ("<A>(pos a: &A, pos b: &Wrap<A>)", "<B>(pos a: &Wrap<B>, pos b: &B)"),
        (
            "<A>(pos a: &A, pos b: &Wrap<A>, pos c: &A)",
            "<B>(pos a: &Wrap<B>, pos b: &B, pos c: &B)",
        ),
    ] {
        assert_eq!(errors(first, second), [], "{first} {second}");
    }

    let conflicts =
        ["first", "second"].map(|arm| (DiagnosticKind::CheckingConflictingCallableOverloadSignature, arm.to_owned()));

    // All parameters are the same one.
    for (first, second) in [
        (
            "<A, D>(pos a: &A, pos b: &A, pos c: &D, pos d: &D, pos e: &D)",
            "<B, C>(pos a: &B, pos b: &C, pos c: &C, pos d: &B, pos e: &Wrap<i32>)",
        ),
        (
            "<const A: usize, const D: usize>(pos a: &Two<A, A>, pos b: &Two<D, D>, pos c: &Two<D, D>)",
            "<const B: usize, const C: usize>(pos a: &Two<B, C>, pos b: &Two<C, B>, pos c: &Two<5, 5>)",
        ),
    ] {
        assert_eq!(errors(first, second), conflicts, "{first} {second}");
    }

    assert_eq!(
        errors(
            "<const A: usize, const D: usize>(pos a: &Two<A, A>, pos b: &Two<D, D>, pos c: &Two<D, D>)",
            "<const B: usize, const C: usize>(pos a: &Two<B, C>, pos b: &Two<C, B>, pos c: &Two<5, 6>)",
        ),
        []
    );
}

#[test]
fn arms_check_constraints_with_every_known_parameter() {
    let errors = |declarations: &str| {
        source_errors(&format!(
            "module app; struct Wrap<T> {{ value: T; }} struct Sized<T, const N: usize> {{ value: T; }}
            struct Pair<T, U> {{ left: T; right: U; }} trait Marked {{}} impl Wrap<u8>(Marked) {{}}
            trait Shown {{}} trait Source {{ type Item; }} struct Numbers {{ value: i32; }}
            impl Numbers(Source) {{ type Item = Wrap<u8>; }} {declarations}"
        ))
        .into_iter()
        .map(|(kind, _)| kind)
        .collect::<Vec<_>>()
    };

    let arms = |first: &str, second: &str| {
        errors(&format!(
            "func first{first} {{}} func second{second} {{}} overload both = {{ first, second }}"
        ))
    };

    let conflicts = [DiagnosticKind::CheckingConflictingCallableOverloadSignature; 2];

    for (first, second, expected) in [
        // `A` is `Wrap<i32>`, whose parameter only the second argument decides.
        (
            "<A>(pos a: &A, pos b: &i32) with(A: Marked)",
            "<B>(pos a: &Wrap<B>, pos b: &B)",
            &[][..],
        ),
        (
            "<A>(pos a: &A, pos b: &u8) with(A: Marked)",
            "<B>(pos a: &Wrap<B>, pos b: &B)",
            &conflicts,
        ),
        (
            "<A>(pos a: &A, pos b: &[u8; 3]) with(A: Marked)",
            "<const N: usize>(pos a: &Sized<u8, N>, pos b: &[u8; N])",
            &[],
        ),
        (
            "<A>(pos a: &A, pos b: &Wrap<i32>, pos c: &i32) with(A: Marked)",
            "<B, C>(pos a: &Wrap<B>, pos b: &B, pos c: &C)",
            &[],
        ),
        // The type of `Item` is known only when the source is.
        (
            "<A>(pos a: &A, pos b: &Numbers) with(A: Marked)",
            "<B>(pos a: &B(Source).Item, pos b: &B) with(B: Source)",
            &conflicts,
        ),
        // `A` can be a type whose own `Item` is `A`.
        (
            "<A>(pos a: &A, pos b: &A) with(A: Source)",
            "<B>(pos a: &B, pos b: &B(Source).Item) with(B: Source)",
            &conflicts,
        ),
    ] {
        assert_eq!(arms(first, second), expected, "{first} {second}");
    }

    let implementations = |decided: &str| {
        errors(&format!(
            "impl First = Pair<A, {decided}>(Shown) with(A: Marked) {{}} impl Second = Pair<Wrap<B>, B>(Shown) {{}}"
        ))
    };

    assert_eq!(implementations("i32"), []);
    assert_eq!(implementations("u8"), [DiagnosticKind::CheckingOverlappingImplementation; 2]);
}

#[test]
fn arms_differ_by_type_equalities_that_never_hold_together() {
    let conflicts =
        ["first", "second"].map(|arm| (DiagnosticKind::CheckingConflictingCallableOverloadSignature, arm.to_owned()));

    for (first, second, conflict) in [
        // No type is a borrow of itself, so a source gives either values or borrows of them.
        (
            "<T, I>(pos to: &T, pos from: I) with(I: Source, I(Source).Item == T)",
            "<T, I>(pos to: &T, pos from: I) with(I: Source, I(Source).Item == &T)",
            false,
        ),
        (
            "<T, I>(pos to: &T, pos from: &I) with(&I: Source, (&I)(Source).Item == T)",
            "<T, I>(pos to: &T, pos from: I) with(I: Source, I(Source).Item == &T)",
            false,
        ),
        // Of these two arms, only the second one has a constraint, which never holds for `&[T]`.
        (
            "<T>(pos to: &T, pos from: &[T])",
            "<T, I>(pos to: &T, pos from: I) with(I: Source, I(Source).Item == T)",
            false,
        ),
        (
            "<T>(pos to: &T, pos from: &[T])",
            "<T, I>(pos to: &T, pos from: I) with(I: Source, I(Source).Item == &T)",
            true,
        ),
        ("<T>(pos value: T) with(T == i32)", "<T>(pos value: T) with(T == u8)", false),
        ("<T>(pos value: T) with(T == i32)", "<T>(pos value: T) with(T == i32)", true),
        ("<T>(pos value: T) with(T == i32)", "<T>(pos value: T)", true),
        // The members can be different ones, or the sources can.
        (
            "<T, I>(pos to: &T, pos from: I) with(I: Source, I(Source).Item == T)",
            "<T, I>(pos to: &T, pos from: I) with(I: Source, I(Source).Other == &T)",
            true,
        ),
        (
            "<T, I, J>(pos to: &T, pos a: I, pos b: J) with(I: Source, J: Source, I(Source).Item == T)",
            "<T, I, J>(pos to: &T, pos a: I, pos b: J) with(I: Source, J: Source, J(Source).Item == &T)",
            true,
        ),
        // A type can be a borrow of a member of itself.
        (
            "<T>(pos value: T) with(T: Source, T == &T(Source).Item)",
            "<T>(pos value: T) with(T: Source)",
            true,
        ),
        (
            "<T, U>(pos a: T, pos b: U) with(T: Source, U: Source, T == T(Source).Item)",
            "<T, U>(pos a: T, pos b: U) with(T: Source, U: Source, U == U(Source).Item, T(Source).Item == U)",
            true,
        ),
    ] {
        let source = format!(
            "module app;
            trait Source {{ type Item; type Other; }}
            impl SliceSource = &[E](Source) {{ type Item = &E; type Other = bool; }}
            func first{first} {{}}
            func second{second} {{}}
            overload both = {{ first, second }}"
        );

        let mut errors = source_errors(&source);

        // The bodies don't decide how a parameter of any type ends.
        errors.retain(|(kind, _)| *kind != DiagnosticKind::CheckingUnresolvedFinalization);

        let expected = if conflict {
            conflicts.to_vec()
        } else {
            Vec::new()
        };

        assert_eq!(errors, expected, "{source}");
    }
}

#[test]
fn methods_differ_by_type_equalities_about_the_parameter_of_their_type() {
    for (first, second, conflict) in [
        ("with(T == i32)", "with(T == u8)", false),
        ("with(T == i32)", "", true),
        ("with(T == i32)", "with(T == i32)", true),
    ] {
        let source = format!(
            "module app;
            struct Bag<T> {{
                value: T;
                func first(pos other: i32) {first} {{}}
                func second(pos other: i32) {second} {{}}
                overload both = {{ first, second }}
            }}"
        );

        let expected = if conflict {
            ["first", "second"]
                .map(|arm| (DiagnosticKind::CheckingConflictingCallableOverloadSignature, arm.to_owned()))
                .to_vec()
        } else {
            Vec::new()
        };

        assert_eq!(source_errors(&source), expected, "{source}");
    }
}

#[test]
fn a_call_selects_the_arm_whose_type_equality_holds() {
    assert_eq!(
        source_errors(
            "module app;
            func put_value<T, I>(pos to: &mut T, pos from: I) -> bool
                with(I: Iterable, I(Iterable).Element == T, I(Iterable).Cursor: IndependentIterator, disposable<I(Iterable).Cursor>(), disposable<T>())
            { for value in move from { to.* = value; } return true; }
            func put_copy<T, I>(pos to: &mut T, pos from: I) -> i32
                with(T: Copyable, I: Iterable, I(Iterable).Element == &T, disposable<I(Iterable).Cursor>())
            { for value in move from { to.* = value.*; } return 1; }
            overload put = { put_value, put_copy }
            func main() {
                let mut number: i32 = 0;
                let numbers: [i32; 3] = [1, 2, 3];
                let moved: bool = put(&mut number, [1, 2, 3]);
                let ranged: bool = put(&mut number, 0..3);
                let copied: i32 = put(&mut number, &numbers);
                let sliced: i32 = put(&mut number, &numbers[0..2]);
            }"
        ),
        []
    );
}
