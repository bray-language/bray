//! Expressions that start with `Self`.

use bray_diagnostics::DiagnosticKind;

use crate::test_support::compilation;

/// Asserts that each of the declarations has no error.
fn assert_accepted(cases: &[&str]) {
    for declarations in cases {
        let compilation = compilation(&format!("module app; {declarations}"));
        let diagnostics = compilation.check_diagnostics();

        assert!(!diagnostics.has_errors(), "{declarations}: {diagnostics:?}");
    }
}

/// Asserts that the declarations have one error, of this kind.
fn assert_rejected(declarations: &str, kind: DiagnosticKind) {
    let compilation = compilation(&format!("module app; {declarations}"));
    let diagnostics = compilation.check_diagnostics();
    let kinds = diagnostics.iter().map(|diagnostic| diagnostic.kind()).collect::<Vec<_>>();

    assert_eq!(kinds, [kind], "{declarations}: {diagnostics:?}");
}

#[test]
fn self_names_the_members_of_the_own_type() {
    assert_accepted(&[
        "
        struct Point { x: i32; y: i32; }

        impl Point
        {
            const START: i32 = 2;
            static func origin() -> Self { return { x = 0, y = 0 }; }
            static func first() -> Self { return Self.origin(); }
            static func second() -> i32 { return Self.START; }
            func third() -> i32 { return Self.origin().x + Self.START; }
        }
        ",
        "
        struct Point
        {
            x: i32;

            construct(pos x: i32) -> Self { return { x = x }; }
            construct twice(pos x: i32) -> Self { return Self(x + x); }
            construct again(pos x: i32) -> Self { return Self.twice(x); }
        }
        ",
    ]);
}

#[test]
fn self_constructs_the_own_type() {
    assert_accepted(&[
        "
        struct Point { x: i32; y: i32; }

        impl Point
        {
            static func one() -> i32 { let point = Self { x = 1, y = 2 }; return point.x; }
        }
        ",
        "
        union Shape { Circle(radius: i32); Empty; }

        impl Shape
        {
            static func empty() -> Self { let shape = Self.Empty; return shape; }
            static func some() -> Self { let shape = Self.Circle(radius = 1); return shape; }
        }
        ",
    ]);
}

#[test]
fn self_includes_the_generic_arguments_of_the_type() {
    assert_accepted(&[
        "
        struct Pair<T>
        {
            x: T;
            y: T;

            construct(pos x: T, pos y: T) -> Self { return { x = x, y = y }; }
        }

        impl Pair<T> with(T: Copyable)
        {
            static func of(pos value: T) -> Self { return Self(value, value); }
            static func twice(pos value: T) -> Self { return Self.of(value); }
            static func written(pos value: T) -> T { let pair = Self { x = value, y = value }; return pair.x; }
        }

        impl Pair<bool>
        {
            static func yes() -> bool { let pair = Self(true, false); return pair.x; }
            static func also() -> bool { let pair = Self { x = true, y = false }; return pair.x; }
            static func third() -> bool { return Self.of(true).x; }
        }
        ",
        "
        union Tree<T> { Leaf(value: T); Empty; }

        impl Tree<T>
        {
            static func leaf(pos value: T) -> Self { let tree = Self.Leaf(value = value); return tree; }
            static func empty() -> Self { let tree = Self.Empty; return tree; }
        }

        impl Tree<u8>
        {
            static func zero() -> Self { let tree = Self.Leaf(value = 0); return tree; }
        }
        ",
    ]);

    assert_rejected(
        "
        struct Pair<T> { x: T; }
        impl Pair<bool> { static func wrong() -> i32 { let pair = Self { x = 1 }; return 1; } }
        ",
        DiagnosticKind::CheckingIncompatibleExpressionType,
    );
}

#[test]
fn a_member_of_self_takes_its_own_generic_arguments() {
    assert_accepted(&["
        struct Pair<T> with(T: Copyable) { x: T; }

        impl Pair<T> with(T: Copyable)
        {
            static func second<U>(pos first: T, pos second: U) -> U with(U: Copyable) { return second; }
            static func written(pos value: T) -> bool { return Self.second<bool>(value, true); }
            static func inferred(pos value: T) -> i32 { return Self.second(value, 1); }
        }
        "]);

    assert_rejected(
        "
        struct Pair<T> { x: T; }

        impl Pair<T>
        {
            static func count<U>() -> i32 { return 1; }
            static func wrong() -> i32 { return Self.count<Missing>(); }
        }
        ",
        DiagnosticKind::BindingUnresolvedName,
    );
}

#[test]
fn a_default_body_uses_self_for_the_members_of_the_trait() {
    assert_accepted(&[
        "
        trait Zero
        {
            const START: i32;
            static func zero() -> Self;
            static func first() -> Self { return Self.zero(); }
            static func second() -> Self { return Self(Zero).zero(); }
            static func third() -> i32 { return Self.START + Self(Zero).START; }
        }

        struct Point { x: i32; }

        impl Point(Zero)
        {
            const START: i32 = 1;
            static func zero() -> Self { return Self { x = 0 }; }
        }

        func use_it() -> i32 { return Point.first().x + Point.second().x + Point.third(); }
        ",
        "
        trait Named { static func number() -> i32; }
        trait Shown with(Self: Named) { static func shown() -> i32 { return Self.number(); } }
        ",
    ]);
}

#[test]
fn self_works_in_an_implementation_for_a_type_form() {
    assert_accepted(&["
        trait Zero { static func zero() -> i32; static func one() -> i32; }

        struct Point { x: i32; }

        impl PointZero = &Point(Zero)
        {
            static func zero() -> i32 { return 0; }
            static func one() -> i32 { return Self(Zero).zero() + Self.zero(); }
        }
        "]);
}

#[test]
fn self_names_the_predicates_of_the_type_and_its_trait() {
    assert_accepted(&[
        "
        struct Door<T>
        {
            mut open: bool;
            item: T;

            predicate closed(door: &Door<T>) = !door.open;

            mut func close() ensures(Self.closed(door = &self)) { self.open = false; }
            func item_of() -> &T requires(Self.closed(door = &self)) { return &self.item; }
        }

        func use_it(pos mut door: Door<i32>) -> i32 { door.close(); return door.item_of().*; }
        ",
        "
        trait Buffer
        {
            predicate filled(value: &Self);
            func size() -> i32 ensures(Self.filled(value = &self));
        }

        struct Packet { length: i32; }

        impl Packet(Buffer)
        {
            predicate filled(value: &Self) = value.length == value.length;
            func size() -> i32 ensures(Self(Buffer).filled(value = &self)) { return self.length; }
        }

        func measure<T>(pos value: &T) -> i32 ensures(T.filled(value = value)) with(T: Buffer) { return value.size(); }
        ",
    ]);
}

#[test]
fn a_wrong_use_of_self_has_one_error() {
    assert_rejected(
        "func f() -> i32 { return Self.zero(); }",
        DiagnosticKind::BindingSelfOutsideType,
    );

    assert_rejected(
        "struct Point { x: i32; } func f() -> i32 { let point = Self { x = 1 }; return 1; }",
        DiagnosticKind::BindingSelfOutsideType,
    );

    assert_rejected(
        "struct Point { x: i32; } impl Point { static func f() -> i32 { return Self.missing(); } }",
        DiagnosticKind::BindingUnresolvedName,
    );

    for expression in ["Self<i32> { x = 1 }", "Self<i32>.of()", "Self<i32>(1)"] {
        assert_rejected(
            &format!(
                "
                struct Pair<T> {{ x: T; construct(pos x: T) -> Self {{ return {{ x = x }}; }} }}
                impl Pair<i32>
                {{
                    static func of() -> Self {{ return {{ x = 1 }}; }}
                    static func f() -> i32 {{ let pair = {expression}; return 1; }}
                }}
                "
            ),
            DiagnosticKind::BindingGenericApplicationRequiresName,
        );
    }
}
