use bray_diagnostics::DiagnosticKind;
use bray_symbols::ConstantValueKind;
use bray_testing::assert_goal_state_diagnostic_kind;

use crate::support::fixtures::source_errors;
use crate::test_support::{compilation, source_constant_value};

const TYPES: &str = r#"
    module app;

    @parts(Equatable, Comparable, Copyable)
    union Level
    {
        Low;
        Middle(pos degree: u32, warning: bool);
        High(pos degree: u32);
    }

    @parts(Equatable, Comparable, Copyable)
    struct Version
    {
        major: u32;
        minor: u32;
        level: Level;
    }

    @parts(Equatable, Comparable)
    struct Holder<T>
    {
        value: T;
    }

    @parts(Equatable, Comparable)
    union Tree
    {
        Leaf(pos value: i32);
        Node(pos left: box Tree, pos right: box Tree);
    }

    @parts(Equatable, Comparable)
    struct Window
    {
        name: &string;
        numbers: &[i32];
        fixed: [u8; 2];
        maybe: i32?;
    }

    struct Plain
    {
        value: i32;
    }

    const func version(pos major: u32, pos minor: u32, pos level: Level) -> Version
    {
        return { major = major, minor = minor, level = level };
    }

    func equal<T>(pos value: &T) -> bool with(T: Equatable<T>)
    {
        return value == value;
    }

    func ordered<T>(pos value: &T) -> bool with(T: Comparable<T>)
    {
        return value < value;
    }

    func sorted<T>(pos value: &T) -> Ordering with(T: TotalOrder<T>)
    {
        return value.compare(value);
    }
"#;

fn errors(source: &str) -> Vec<(DiagnosticKind, String)> {
    source_errors(&format!("{TYPES}\n{source}"))
}

fn assert_constants(source: &str, expected: &[(&str, bool)]) {
    let constants = expected
        .iter()
        .enumerate()
        .map(|(index, (expression, _))| format!("const RESULT_{index}: bool = {expression};\n"))
        .collect::<String>();

    assert_eq!(errors(&format!("{source}\n{constants}")), []);

    let compilation = compilation(&format!("{TYPES}\n{source}\n{constants}"));

    for (index, (expression, expected)) in expected.iter().enumerate() {
        let value = source_constant_value(&compilation, &format!("RESULT_{index}"));

        assert_eq!(value.kind(), &ConstantValueKind::Boolean(*expected), "{expression}");
    }
}

#[test]
fn fields_are_compared_in_the_order_of_their_declaration() {
    assert_constants(
        "",
        &[
            ("version(1, 2, Level.Low) == version(1, 2, Level.Low)", true),
            ("version(1, 2, Level.Low) == version(1, 3, Level.Low)", false),
            ("version(1, 2, Level.Low) != version(1, 2, Level.High(1))", true),
            ("version(1, 9, Level.Low) < version(2, 1, Level.Low)", true),
            ("version(2, 1, Level.Low) < version(1, 9, Level.Low)", false),
            ("version(1, 2, Level.High(1)) > version(1, 2, Level.Low)", true),
            ("version(1, 2, Level.Low) <= version(1, 2, Level.Low)", true),
        ],
    );
}

#[test]
fn the_variant_of_a_union_decides_before_its_payload() {
    assert_constants(
        "",
        &[
            ("Level.Low == Level.Low", true),
            ("Level.High(3) == Level.High(3)", true),
            ("Level.High(3) == Level.High(4)", false),
            ("Level.High(3) == Level.Middle(3, warning = false)", false),
            ("Level.Low < Level.Middle(0, warning = false)", true),
            ("Level.Middle(9, warning = true) < Level.High(1)", true),
            ("Level.High(1) < Level.Middle(9, warning = true)", false),
            ("Level.High(1) < Level.High(2)", true),
            ("Level.Middle(1, warning = true) < Level.Middle(2, warning = false)", true),
            ("Level.Middle(1, warning = true) > Level.Middle(1, warning = false)", true),
        ],
    );
}

#[test]
fn built_in_types_have_equality_from_their_parts() {
    assert_constants(
        r#"
        const func number(pos value: i32) -> Result<i32, bool>
        {
            return if value < 0 { yield Error(true); } else { yield Ok(value); };
        }
        "#,
        &[
            ("number(1) == number(1)", true),
            ("number(1) == number(2)", false),
            ("number(-1) == number(-2)", true),
            ("number(-1) == number(1)", false),
            ("Ordering.Less == Ordering.Less", true),
            ("Ordering.Less == Ordering.Greater", false),
            ("(1..4) == (1..4)", true),
            ("(1..4) == (1..5)", false),
        ],
    );
}

#[test]
fn every_kind_of_part_can_be_compared() {
    assert_eq!(
        errors(
            r#"
            func check(pos window: &Window, pos tree: &Tree, pos nothing: &unit) -> bool
            {
                return equal(window) && ordered(window) && equal(tree) && ordered(tree) && equal(nothing);
            }
            "#
        ),
        []
    );
}

#[test]
fn a_generic_type_has_the_trait_when_the_types_of_its_parts_do() {
    assert_eq!(
        errors(
            r#"
            func check<T>(pos numbers: &Holder<i32>, pos nested: &Holder<Holder<string>>, pos open: &Holder<T>) -> bool
                with(T: Comparable<T>)
                with(T: Equatable<T>)
            {
                return equal(numbers) && ordered(nested) && equal(open) && ordered(open);
            }
            "#
        ),
        []
    );

    for (call, constraint) in [
        ("equal(value)", "pos value: &Holder<Plain>"),
        ("ordered(value)", "pos value: &Holder<Plain>"),
        ("equal(value)", "pos value: &Holder<T>"),
    ] {
        let kinds = errors(&format!("func check<T>({constraint}) -> bool {{ return {call}; }}"));

        assert!(
            matches!(kinds.as_slice(), [(DiagnosticKind::CheckingTypeLacksTrait, _)]),
            "{call} with {constraint}: {kinds:?}"
        );
    }
}

#[test]
fn types_that_contain_each_other_can_be_compared() {
    assert_eq!(
        errors(
            r#"
            @parts(Equatable)
            struct Folder
            {
                name: string;
                first: (box Entry)?;
            }

            @parts(Equatable)
            union Entry
            {
                File(pos name: string);
                Nested(pos folder: Folder);
            }

            func check(pos folder: &Folder, pos entry: &Entry) -> bool
            {
                return equal(folder) && equal(entry);
            }
            "#
        ),
        []
    );
}

#[test]
fn an_order_is_total_when_every_part_has_a_total_order() {
    assert_eq!(
        errors(
            r#"
            func check<T>(pos version: &Version, pos numbers: &Holder<i32>, pos open: &Holder<T>) -> bool
                with(T: TotalOrder<T>)
            {
                return sorted(version) == sorted(numbers) && sorted(open) == Ordering.Equal;
            }
            "#
        ),
        []
    );

    for ty in ["Holder<r64>", "Holder<T>", "Tree"] {
        let kinds = errors(&format!(
            "func check<T>(pos value: &{ty}) -> Ordering with(T: Comparable<T>) {{ return sorted(value); }}"
        ));

        assert!(
            matches!(
                kinds.as_slice(),
                [(
                    DiagnosticKind::CheckingTypeLacksTrait | DiagnosticKind::CheckingNoApplicableCandidate,
                    _
                )]
            ),
            "{ty}: {kinds:?}"
        );
    }
}

#[test]
fn every_part_needs_the_trait() {
    let source = format!(
        r#"{TYPES}
        @parts(Equatable)
        struct Outer
        {{
            count: i32;
            plain: Plain;
        }}

        @parts(Equatable)
        union Choice
        {{
            First(pos plain: Plain);
            Second;
        }}
        "#
    );

    assert_eq!(
        source_errors(&source).into_iter().map(|(kind, _)| kind).collect::<Vec<_>>(),
        [DiagnosticKind::CheckingPartLacksTrait; 2]
    );

    assert_goal_state_diagnostic_kind(compilation(&source).check_diagnostics(), DiagnosticKind::CheckingPartLacksTrait);
}

#[test]
fn a_type_without_readable_parts_gets_nothing_from_them() {
    for declaration in [
        "@layout(stable, pack = 1) struct Packed { small: u8; large: u32; }",
        "@layout(c, tag = none) union Native { Whole(value: u32); Half(value: u16); }",
    ] {
        let source = format!("{TYPES}\n@parts(Equatable)\n{declaration}");

        assert_eq!(
            source_errors(&source).into_iter().map(|(kind, _)| kind).collect::<Vec<_>>(),
            [DiagnosticKind::CheckingHiddenParts],
            "{declaration}"
        );

        assert_goal_state_diagnostic_kind(
            compilation(&source).check_diagnostics(),
            DiagnosticKind::CheckingHiddenParts,
        );
    }
}

#[test]
fn a_type_gets_a_trait_from_its_parts_or_from_an_implementation() {
    let source = format!(
        r#"{TYPES}
        @parts(Equatable)
        struct Twice
        {{
            value: i32;
        }}

        impl Twice(Equatable<Twice>)
        {{
            func equals(pos rhs: &Twice) -> bool
            {{
                return true;
            }}
        }}
        "#
    );

    assert_eq!(
        source_errors(&source).into_iter().map(|(kind, _)| kind).collect::<Vec<_>>(),
        [DiagnosticKind::CheckingOverlappingImplementation]
    );

    // A separate implementation is fine for a trait that the directive doesn't name.
    assert_eq!(
        errors(
            r#"
            @parts(Equatable)
            struct Reversed
            {
                value: i32;
            }

            impl Reversed(Comparable<Reversed>)
            {
                func compare(pos rhs: &Reversed) -> Ordering
                {
                    return rhs.value.compare(&self.value);
                }
            }
            "#
        ),
        []
    );
}

#[test]
fn a_type_without_the_directive_has_no_comparison() {
    let kinds = errors("func check(pos left: &Plain, pos right: &Plain) -> bool { return left == right; }");

    assert!(
        matches!(kinds.as_slice(), [(DiagnosticKind::CheckingTypeLacksTrait, _)]),
        "{kinds:?}"
    );
}

const ORDERED: &str = "
    @parts(Equatable, TotalOrder)
    struct Interval { start: i32; count: u8; }

    @parts(TotalOrder)
    union Token { End; Word(pos text: string); Nested(pos inner: box Token); Pair(pos both: (i32, Interval)); }

    @parts(TotalOrder)
    struct Tagged<T> { value: T; tag: Interval; }

    @parts(TotalOrder)
    struct Chain<T> { value: T; next: (box Chain<T>)?; }

    @parts(Comparable)
    struct Mixed { tagged: Tagged<i32>; ratio: r64; }

    const func interval(pos start: i32, pos count: u8) -> Interval { return { start = start, count = count }; }
";

#[test]
fn a_total_order_of_the_parts_gives_each_pair_an_order() {
    let source = format!(
        "{ORDERED}
        const func nested(pos start: i32) -> Token {{ return Token.Pair((1, interval(start, 2))); }}
        const func later(pos left: &Interval, pos right: &Interval) -> Ordering
        {{
            return left.start.compare(&right.start).then(left.compare(right).reverse());
        }}"
    );

    assert_constants(
        &source,
        &[
            ("interval(1, 2).compare(&interval(1, 3)) == Ordering.Less", true),
            (
                "interval(1, 2).compare(&interval(1, 2)).then(Ordering.Greater) == Ordering.Greater",
                true,
            ),
            ("later(&interval(1, 2), &interval(1, 3)) == Ordering.Greater", true),
            ("interval(1, 2) < interval(0, 3)", false),
            ("interval(1, 2) >= interval(1, 2)", true),
            ("Token.End < nested(1)", true),
            ("nested(2) > nested(1)", true),
            ("nested(2).compare(&nested(2)) == Ordering.Equal", true),
        ],
    );
}

#[test]
fn a_type_meets_the_total_order_that_it_names() {
    let check = |body: &str| {
        errors(&format!(
            "{ORDERED} func check<T, U>() with(T: TotalOrder<T>, U: Comparable<U>) {{ {body} }}
        func total<T>() with(T: TotalOrder<T>) {{}}
        func partial<T>() with(T: Comparable<T>) {{}}"
        ))
    };

    // A type that contains itself has a total order too.
    for ty in [
        "Interval",
        "Token",
        "Tagged<i32>",
        "Tagged<T>",
        "Tagged<Tagged<T>>",
        "Chain<string>",
        "Chain<T>",
        "(Token, Tagged<T>)",
        "Token?",
        "[Token; 3]",
    ] {
        assert_eq!(check(&format!("total<{ty}>(); partial<{ty}>();")), [], "{ty}");
    }

    for (ty, lacks) in [
        ("Tagged<r64>", "total"),
        ("Tagged<r64>", "partial"),
        ("Tagged<U>", "total"),
        ("Tagged<U>", "partial"),
        ("Chain<r64>", "total"),
        ("Chain<U>", "partial"),
        ("Mixed", "total"),
    ] {
        assert_eq!(check(&format!("{lacks}<{ty}>();")).len(), 1, "{lacks}<{ty}>");
    }

    assert_eq!(check("partial<Mixed>();"), []);
}

#[test]
fn a_total_order_needs_one_of_every_part() {
    let kinds = |source: &str| {
        errors(source)
            .into_iter()
            .map(|(kind, text)| (kind, text.trim().to_owned()))
            .collect::<Vec<_>>()
    };

    let lacks = |name: &str| [(DiagnosticKind::CheckingPartLacksTrait, name.to_owned())];
    let repeats = |name: &str| [(DiagnosticKind::CheckingRepeatedPartsTrait, name.to_owned())];

    assert_eq!(kinds("@parts(TotalOrder) struct Point { x: r64; }"), lacks("TotalOrder"));

    assert_eq!(
        kinds("@parts(TotalOrder) struct Point { x: i32; y: (i32, [r64; 2]); }"),
        lacks("TotalOrder")
    );

    assert_eq!(
        kinds("@parts(Comparable) struct Part { x: i32; } @parts(TotalOrder) struct Whole { part: Part; }"),
        []
    );

    // Both names stand for an implementation of `Comparable`.
    assert_eq!(
        kinds("@parts(Comparable, TotalOrder) struct Point { x: i32; }"),
        repeats("TotalOrder")
    );

    assert_eq!(
        kinds("@parts(TotalOrder, Comparable) struct Point { x: i32; }"),
        repeats("Comparable")
    );

    let both = kinds(
        "@parts(TotalOrder) struct Point { x: i32; }
        impl Point(Comparable<Point>) { func compare(pos rhs: &Point) -> Ordering { return self.x.compare(&rhs.x); } }",
    );

    assert!(
        both.iter()
            .all(|(kind, _)| *kind == DiagnosticKind::CheckingOverlappingImplementation)
            && !both.is_empty(),
        "{both:?}"
    );
}

#[test]
fn a_generic_type_that_contains_itself_is_ordered_when_its_other_parts_are() {
    let types = "
        @parts(Equatable, Comparable)
        struct Link<T> { value: T; next: (box Link<T>)?; }

        @parts(Equatable, Comparable)
        struct Ring<T> { value: T; others: [box Ring<T>; 2]; }

        func order<T>() with(T: Comparable<T>) {}
    ";

    assert_eq!(
        errors(&format!(
            "{types} func check() {{ order<Link<i32>>(); order<Link<string>>(); order<Ring<i32>>(); }}"
        )),
        []
    );

    assert_eq!(
        errors(&format!("{types} func check() {{ order<Link<Plain>>(); }}"))
            .into_iter()
            .map(|(kind, _)| kind)
            .collect::<Vec<_>>(),
        [DiagnosticKind::CheckingTypeLacksTrait]
    );
}

#[test]
fn a_constant_calls_the_comparison_of_a_composite_type() {
    assert_constants(
        "",
        &[
            ("(1, 2).equals(&(1, 2))", true),
            ("(1, 2).equals(&(1, 3))", false),
            ("version(1, 2, Level.Low).equals(&version(1, 2, Level.Low))", true),
            ("(1, 2).compare(&(1, 3)) == Ordering.Less", true),
        ],
    );
}

#[test]
fn a_constant_comparison_reports_only_the_error_in_the_comparison_of_a_part() {
    let kinds = errors(
        "
        struct Key { value: i32; }

        impl KeyOrder = Key(Comparable<Key>)
        {
            const func compare(pos rhs: &Key) -> Ordering { return missing(rhs); }
        }

        @parts(Comparable)
        struct Lock { key: Key; other: i32; }

        const FIRST: Lock = { key = { value = 1 }, other = 1 };
        const SECOND: Lock = { key = { value = 1 }, other = 2 };
        const LESS: bool = FIRST < SECOND;
        const PAIR: bool = (FIRST, 1) < (SECOND, 1);
        ",
    )
    .into_iter()
    .map(|(kind, _)| kind)
    .collect::<Vec<_>>();

    assert_eq!(kinds, [DiagnosticKind::CheckingUnknownUnionVariant]);
}
