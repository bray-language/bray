//! A consuming method copies a copyable receiver and moves every other one.

use bray_diagnostics::DiagnosticKind;

use crate::support::fixtures::source_errors;

const DECLARATIONS: &str = r"
    module app;

    @parts(Copyable)
    struct Point
    {
        mut x: i32;

        consume func taken() -> i32 { return self.x; }

        consume mut func moved() -> Point { self.x = 0; return self; }

        func twice() -> i32 { return self.taken() ^ self.taken(); }
    }

    struct Ticket
    {
        mut number: i32;

        consume func taken() -> i32 { return self.number; }

        consume mut func renumbered() -> Ticket { self.number = 0; return self; }
    }

    struct Pair
    {
        point: Point;
        ticket: Ticket;
    }

    trait Taken { consume func value() -> i32; }

    impl Point(Taken) { consume func value() -> i32 { return self.x; } }
    impl Ticket(Taken) { consume func value() -> i32 { return self.number; } }
";

fn kinds(function: &str) -> Vec<DiagnosticKind> {
    source_errors(&format!("{DECLARATIONS}\n{function}"))
        .into_iter()
        .map(|(kind, _)| kind)
        .collect()
}

#[test]
fn a_consuming_method_copies_a_copyable_receiver() {
    for function in [
        "func run(pos point: Point) -> i32 { let first = point.taken(); return first ^ point.taken() ^ point.x; }",
        "func run(pos point: Point) -> Point { _ = point.moved(); return point; }",
        "func run(pos point: &Point) -> i32 { return point.taken() ^ point.moved().x; }",
        "func run(pos point: & &Point) -> i32 { return point.taken() ^ point.taken(); }",
        "func run(pos point: &mut Point) -> i32 { _ = point.moved(); return point.taken(); }",
        "func run(pos point: & box Point) -> i32 { return point.taken() ^ point.taken(); }",
        "func run(pos point: box Point) -> i32 { return point.taken() ^ point.taken(); }",
        "func run(pos pair: &Pair) -> i32 { return pair.point.taken() ^ pair.point.taken(); }",
        "func run(pos points: &[Point; 2]) -> i32 { return points[0].taken() ^ points[0].taken(); }",
        "func run<T>(pos value: &T) -> i32 with(T: Taken, T: Copyable) { return value.value() ^ value.value(); }",
        "func run<T>(pos value: T) -> i32 with(T: Taken, T: Copyable) { return value.value() ^ value.value(); }",
    ] {
        assert_eq!(kinds(function), [], "{function}");
    }
}

#[test]
fn a_consuming_method_moves_every_other_receiver() {
    use DiagnosticKind::{CheckingIncompatibleCandidate, CheckingUseOfMovedStorage};

    for (function, expected) in [
        (
            "func run(pos ticket: Ticket) -> i32 { let first = ticket.taken(); return first ^ ticket.taken(); }",
            CheckingUseOfMovedStorage,
        ),
        (
            "func run<T>(pos value: T) -> i32 with(T: Taken) { let first = value.value(); return first ^ value.value(); }",
            CheckingUseOfMovedStorage,
        ),
        (
            "func run(pos ticket: &Ticket) -> i32 { return ticket.taken(); }",
            CheckingIncompatibleCandidate,
        ),
        (
            "func run(pos ticket: &mut Ticket) -> Ticket { return ticket.renumbered(); }",
            CheckingIncompatibleCandidate,
        ),
        (
            "func run(pos ticket: & box Ticket) -> i32 { return ticket.taken(); }",
            CheckingIncompatibleCandidate,
        ),
        (
            "func run<T>(pos value: &T) -> i32 with(T: Taken) { return value.value(); }",
            CheckingIncompatibleCandidate,
        ),
    ] {
        assert_eq!(kinds(function), [expected], "{function}");
    }
}

#[test]
fn a_copied_receiver_must_still_hold_a_value() {
    assert_eq!(
        kinds("func run(pos pair: Pair) -> i32 { let other = pair; return pair.point.taken() ^ other.ticket.number; }"),
        [DiagnosticKind::CheckingUseOfMovedStorage]
    );

    assert_eq!(
        kinds(
            "func run(mut point: Point) -> i32 { let changing = &mut point; let taken = point.taken(); changing.x = 1; return taken; }"
        ),
        [DiagnosticKind::CheckingConflictingBorrow]
    );
}

#[test]
fn a_constant_uses_a_copy_of_the_receiver() {
    const POINT: &str = r"
        module app;

        @parts(Copyable)
        struct Point
        {
            mut x: i32;
            y: i32;

            const consume func first() -> i32 { return self.x; }

            const consume mut func moved() -> i32 { self.x = 100; return self.x ^ self.y; }
        }

        trait Flipped { const consume func flipped() -> i32; }

        impl i32(Flipped) { const consume func flipped() -> i32 { return self ^ 1; } }
    ";

    for (parameter, argument) in [
        ("Point", "point"),
        ("&Point", "&point"),
        ("& &Point", "& &point"),
        ("&mut Point", "&mut point"),
    ] {
        // `moved` changes only its copy, so `first` still gives 4: (100 ^ 2) ^ 4 == 98.
        let source = |expected: i32| {
            format!(
                r"{POINT}
                    const func through(pos point: {parameter}) -> i32
                    {{
                        return point.moved() ^ point.first();
                    }}

                    const func run() -> i32
                    {{
                        let mut point = Point {{ x = 4, y = 2 }};

                        return through({argument});
                    }}

                    const VALUE: i32 = run();

                    func check() -> i32 ensures(result == {expected}) {{ return VALUE; }}
                "
            )
        };

        assert_eq!(source_errors(&source(98)), [], "{parameter}");

        assert_eq!(
            source_errors(&source(99)).into_iter().map(|(kind, _)| kind).collect::<Vec<_>>(),
            [DiagnosticKind::CheckingPostconditionNotProven],
            "{parameter}"
        );
    }

    // The change behind the mutable borrow comes after the first copy and before the second one.
    assert_eq!(
        source_errors(&format!(
            r"{POINT}
                const func through(pos point: &mut Point) -> i32
                {{
                    let before = point.moved();

                    point.x = 7;

                    return before ^ point.first();
                }}

                const func number(pos value: &mut i32) -> i32 {{ return value.flipped(); }}

                const func run() -> i32
                {{
                    let mut point = Point {{ x = 4, y = 2 }};
                    let mut other = 8;

                    return through(&mut point) ^ number(&mut other);
                }}

                const VALUE: i32 = run();

                func check() -> i32 ensures(result == 104) {{ return VALUE; }}
            "
        )),
        []
    );
}

#[test]
fn a_constant_iterates_a_copy_of_a_borrowed_iterator() {
    for borrow in ["&", "&mut "] {
        let source = |expected: i32| {
            format!(
                r"
                    module app;

                    @parts(Copyable)
                    struct Countdown {{ mut left: i32; }}

                    impl Countdown(Iterator)
                    {{
                        type Element = i32;

                        mut func next() -> i32? {{ return none; }}
                    }}

                    const func through(pos cursor: {borrow}Countdown) -> i32
                    {{
                        let mut copied = cursor.iterate();

                        copied.left = 8;

                        return copied.left ^ cursor.left;
                    }}

                    const func run() -> i32
                    {{
                        let mut cursor = Countdown {{ left = 3 }};

                        return through({borrow}cursor);
                    }}

                    const VALUE: i32 = run();

                    func check() -> i32 ensures(result == {expected}) {{ return VALUE; }}
                "
            )
        };

        assert_eq!(source_errors(&source(11)), [], "{borrow}");

        assert_eq!(
            source_errors(&source(0)).into_iter().map(|(kind, _)| kind).collect::<Vec<_>>(),
            [DiagnosticKind::CheckingPostconditionNotProven],
            "{borrow}"
        );
    }
}

#[test]
fn a_consuming_call_through_a_borrow_uses_the_implementation_for_the_copyable_value() {
    const TRAITS: &str = r"
        module app;

        @parts(Copyable)
        struct Point {}
        struct Ticket {}

        trait Which { type Output; consume func which() -> Output; }

        impl Point(Which) { type Output = i32; consume func which() -> i32 { return 1; } }
        impl &Point(Which) { type Output = bool; consume func which() -> bool { return true; } }

        impl Ticket(Which) { type Output = i32; consume func which() -> i32 { return 1; } }
        impl &Ticket(Which) { type Output = bool; consume func which() -> bool { return true; } }

        trait Kept { consume func least(pos other: Self) -> Self; }

        impl T(Kept) with(disposable<T>()) { consume func least(pos other: T) -> T { return other; } }
    ";

    for function in [
        "func run(pos value: &Point) -> i32 { return value.which(); }",
        "func run(pos value: &mut Point) -> i32 { return value.which(); }",
        "func run(pos value: & &Point) -> i32 { return value.which(); }",
        "func run(pos value: &Point) -> bool { return value(Which).which(); }",
        "func run(pos value: &Ticket) -> bool { return value.which(); }",
        "func run(pos letter: &char) -> char { return letter.least('m'); }",
        "func run<T>(pos value: &T) -> T(Which).Output with(T: Which, &T: Which, T: Copyable) { return value.which(); }",
        "func run<T>(pos value: &T) -> (&T)(Which).Output with(T: Which, &T: Which) { return value.which(); }",
        "func run<T>(pos value: &T) -> (&T)(Which).Output with(&T: Which) { return value.which(); }",
        "func run<T>(pos value: &T, pos other: T) -> T with(T: Copyable) { return value.least(other); }",
        "func run<T>(pos value: &T, pos other: T) -> T with(T: Copyable, &T: Kept) { return value.least(other); }",
        "func run(pos value: &Ticket, pos other: &Ticket) -> &Ticket borrows(value, other) { return value.least(other); }",
    ] {
        assert_eq!(source_errors(&format!("{TRAITS}\n{function}")), [], "{function}");
    }

    let errors = source_errors(
        r"
        module app;

        @parts(Copyable)
        struct Point {}

        trait One { consume func name() -> i32; }
        trait Two { consume func name() -> i32; }

        impl Point(One) { consume func name() -> i32 { return 1; } }
        impl &Point(Two) { consume func name() -> i32 { return 2; } }

        func run(pos point: &Point) -> i32 { return point.name(); }
        ",
    );

    assert_eq!(
        errors.into_iter().map(|(kind, _)| kind).collect::<Vec<_>>(),
        [DiagnosticKind::CheckingAmbiguousCandidate]
    );
}

#[test]
fn an_implementation_for_the_borrow_serves_a_constrained_value_without_a_copy() {
    const DECLARATIONS: &str = r"
        module app;

        trait Which { type Output; consume func which() -> Output; }

        impl &U(Which) { type Output = bool; consume func which() -> bool { return true; } }
    ";

    for function in [
        "func run<T>(pos value: &T) -> bool with(T: Which) { return value.which(); }",
        "func run<T>(pos value: &T) -> T(Which).Output with(T: Which, T: Copyable) { return value.which(); }",
    ] {
        assert_eq!(source_errors(&format!("{DECLARATIONS}\n{function}")), [], "{function}");
    }
}

#[test]
fn a_loop_over_a_borrowed_array_lends_its_elements() {
    for function in [
        "func run(pos numbers: &[i32; 3]) { for number in &numbers.* { let lent: &i32 = number; _ = lent; } }",
        "func run(pos numbers: [i32; 3]) { for number in &numbers { let lent: &i32 = number; _ = lent; } }",
        "func run(pos mut numbers: [i32; 3]) { for number in &mut numbers { number.* = 1; } }",
        "func run(pos numbers: &[i32; 3]) -> i32? { let mut cursor = numbers.iterate(); return cursor.next(); }",
        "func run(pos numbers: &[i32; 3]) -> (&i32)? { let mut cursor = (&numbers[..]).iterate(); return cursor.next(); }",
    ] {
        assert_eq!(source_errors(&format!("module app;\n{function}")), [], "{function}");
    }
}
