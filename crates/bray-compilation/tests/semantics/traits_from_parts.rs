use bray_diagnostics::DiagnosticKind;
use bray_symbols::ConstantValueKind;
use bray_testing::assert_goal_state_diagnostic_kind;

use crate::support::fixtures::source_errors;
use crate::test_support::{compilation, diagnostic_kinds, source_constant_value};

/// A trait of an ordinary module, and how a type gets it from its parts.
const SUM: &str = r#"
    module app;

    trait Sink
    {
        mut func add(pos value: u32);
    }

    trait Summed<S>
    {
        func add_to(pos sink: &mut S);
    }

    impl NumberSummed = u32(Summed<S>) with(S: Sink)
    {
        func add_to(pos sink: &mut S)
        {
            sink.add(self);
        }
    }

    impl BorrowSummed = &T(Summed<S>) with(S: Sink, T: Summed<S>)
    {
        func add_to(pos sink: &mut S)
        {
            (self.*)(Summed<S>).add_to(sink);
        }
    }

    impl BoxSummed = box T(Summed<S>) with(S: Sink, T: Summed<S>)
    {
        func add_to(pos sink: &mut S)
        {
            (self.*)(Summed<S>).add_to(sink);
        }
    }

    @parts
    impl SummedParts = T(Summed<S>) with(S: Sink)
    {
        func add_to(pos sink: &mut S)
        {
            for part in parts self
            {
                part.add_to(sink);
            }
        }
    }

    struct Total
    {
        mut value: u32;
    }

    impl TotalSink = Total(Sink)
    {
        mut func add(pos value: u32)
        {
            self.value += value;
        }
    }

    func add<T>(pos value: &T, pos total: &mut Total) with(T: Summed<Total>)
    {
        value.add_to(total);
    }
"#;

fn errors(source: &str) -> Vec<(DiagnosticKind, String)> {
    source_errors(&format!("{SUM}\n{source}"))
}

#[test]
fn a_type_gets_a_trait_from_its_parts() {
    assert_eq!(errors(""), []);

    assert_eq!(
        errors(
            r#"
            @parts(Summed)
            struct Pair
            {
                left: u32;
                right: u32;
            }

            @parts(Summed)
            struct Empty
            {
            }

            @parts(Summed)
            union Amount
            {
                Nothing;
                One(pos value: u32);
                Both(pos pair: Pair, rest: u32);
            }

            @parts(Summed)
            union Tree
            {
                Leaf(pos value: u32);
                Node(pos left: box Tree, pos right: box Tree);
            }

            @parts(Summed)
            struct Holder<T>
            {
                value: T;
                borrowed: &u32;
            }

            func sum(pos pair: &Pair, pos empty: &Empty, pos amount: &Amount, pos tree: &Tree, pos total: &mut Total)
            {
                add(pair, &mut total.*);
                add(empty, &mut total.*);
                add(amount, &mut total.*);
                add(tree, &mut total.*);
                pair(Summed<Total>).add_to(total);
            }

            func sum_tuple<T>(pos pair: &(Pair, (T, u32)), pos total: &mut Total) with(T: Summed<Total>)
            {
                add(pair, total);
            }

            func sum_holder(pos holder: &Holder<Amount>, pos total: &mut Total)
            {
                add(holder, total);
            }

            func sum_any<T>(pos holder: &Holder<T>, pos total: &mut Total) with(T: Summed<Total>)
            {
                add(holder, total);
            }
            "#
        ),
        []
    );
}

#[test]
fn every_part_needs_the_trait_of_a_marked_implementation() {
    assert_eq!(
        errors("@parts(Summed) struct Named { name: string; count: u32; }"),
        [(DiagnosticKind::CheckingPartLacksTrait, "Summed".to_owned())]
    );

    assert_eq!(
        errors(
            r#"
            @parts(Summed)
            struct Holder<T>
            {
                value: T;
            }

            func sum(pos holder: &Holder<string>, pos total: &mut Total)
            {
                add(holder, total);
            }
            "#
        )
        .len(),
        1
    );

    // The parts of a type that doesn't ask for the trait say nothing about it.
    assert_eq!(
        errors("struct Pair { left: u32; } func sum(pos pair: &Pair, pos total: &mut Total) { add(pair, total); }")
            .len(),
        1
    );
}

#[test]
fn a_type_has_to_meet_the_other_constraints_of_a_marked_implementation() {
    let uses = |declaration: &str| {
        errors(&format!(
            r#"
            struct Silent {{}}

            {declaration}

            func run(pos value: &Subject, pos silent: &mut Silent)
            {{
                value(Summed<Silent>).add_to(silent);
            }}
            "#
        ))
        .len()
    };

    // No argument decides a part of these types, and `Silent` still is no sink.
    assert_eq!(uses("@parts(Summed) struct Subject { left: u32; right: u32; }"), 1);
    assert_eq!(uses("@parts(Summed) struct Subject {}"), 1);
    assert_eq!(uses("@parts(Summed) union Subject { None; Some(pos value: u32); }"), 1);

    let compares = |parts: &str| {
        source_errors(&format!(
            r#"
            module app;

            trait Unchanged
            {{
                func is_unchanged(other: &Self) -> bool;
            }}

            impl NumberUnchanged = u32(Unchanged)
            {{
                func is_unchanged(other: &u32) -> bool {{ return self == other.*; }}
            }}

            @parts
            impl UnchangedParts = T(Unchanged)
                with(T: Equatable<T>)
            {{
                func is_unchanged(other: &T) -> bool {{ return self == other.*; }}
            }}

            @parts({parts})
            struct Pair
            {{
                left: u32;
                right: u32;
            }}

            func run(pos pair: &Pair) -> bool
            {{
                return pair.is_unchanged(other = pair);
            }}
            "#
        ))
    };

    assert_eq!(compares("Equatable, Unchanged"), []);
    assert_ne!(compares("Unchanged"), []);
}

#[test]
fn a_loop_over_the_parts_needs_a_marked_implementation() {
    let misplaced = |text: &str| [(DiagnosticKind::BindingMisplacedParts, text.to_owned())];

    assert_eq!(
        errors(
            "impl TotalSummed = Total(Summed<S>) with(S: Sink) { func add_to(pos sink: &mut S) { for part in parts self {} } }"
        ),
        misplaced("parts self")
    );

    assert_eq!(
        errors("trait Empty { func run(); } @parts impl EmptyParts = T(Empty) { func run() { for part in parts self.x {} } }").last(),
        misplaced("parts self.x").last()
    );

    // The word is an ordinary name everywhere else.
    assert_eq!(
        errors("func f(pos parts: [u32; 3]) -> usize { for part in parts {} return parts.length(); }"),
        []
    );

    assert_goal_state_diagnostic_kind(
        compilation("module app; trait Empty { func run(); } @parts impl EmptyParts = T(Empty) { func run() { for part in parts self.x {} } }").check_diagnostics(),
        DiagnosticKind::BindingMisplacedParts,
    );
}

#[test]
fn a_loop_over_the_parts_is_not_inside_another_one() {
    assert_eq!(
        errors(
            r#"
            trait Twice { func twice() -> u32; }

            @parts
            impl TwiceParts = T(Twice)
            {
                func twice() -> u32
                {
                    for part in parts self { for other in parts self { _ = other.twice(); } }
                    for part in parts self { _ = part.twice(); }

                    return 0;
                }
            }
            "#
        ),
        [(DiagnosticKind::BindingNestedParts, "parts self".to_owned())]
    );

    assert_goal_state_diagnostic_kind(
        compilation("module app; trait Empty { func run(); } @parts impl EmptyParts = T(Empty) { func run() { for part in parts self { for other in parts self {} } } }").check_diagnostics(),
        DiagnosticKind::BindingNestedParts,
    );
}

#[test]
fn a_marked_implementation_is_for_every_type() {
    assert_eq!(
        errors("trait Empty { func run(); } @parts impl EmptyParts = Total(Empty) { func run() {} }"),
        [(DiagnosticKind::CheckingPartsImplementationSubject, "Total".to_owned())]
    );

    assert_eq!(
        errors("trait Empty { func run(); } @parts impl EmptyParts = &T(Empty) { func run() {} }"),
        [(DiagnosticKind::CheckingPartsImplementationSubject, "&T".to_owned())]
    );

    assert_ne!(
        errors(
            "trait Same<T> { func run(pos other: &T); } @parts impl SameParts = T(Same<Self>) { func run(pos other: &T) {} }"
        ),
        []
    );

    assert_ne!(errors("@parts impl TotalParts = Total { func run() {} }"), []);

    assert_goal_state_diagnostic_kind(
        compilation("module app; trait Empty { func run(); } @parts impl EmptyParts = &T(Empty) { func run() {} }")
            .check_diagnostics(),
        DiagnosticKind::CheckingPartsImplementationSubject,
    );
}

#[test]
fn a_trait_has_one_marked_implementation() {
    assert_eq!(
        errors(
            r#"
            trait Empty { func run(); }

            @parts
            impl EmptyParts = T(Empty) { func run() {} }

            @parts
            impl OtherParts = T(Empty) { func run() {} }
            "#
        )
        .into_iter()
        .map(|(kind, _)| kind)
        .collect::<Vec<_>>(),
        // Each of the two gets the error.
        [DiagnosticKind::CheckingOverlappingImplementation; 2]
    );
}

#[test]
fn a_part_stays_in_its_loop() {
    let leaving = |body: &str| {
        errors(&format!(
            r#"
            trait Counted {{ func count() -> u32; }}

            @parts
            impl CountedParts = T(Counted)
            {{
                func count() -> u32
                {{
                    {body}
                }}
            }}
            "#
        ))
    };

    let error = |text: &str| [(DiagnosticKind::CheckingPartLeavesLoop, text.to_owned())];

    assert_eq!(
        leaving(
            r#"
            let found = for part in parts self { if part.count() == 0 { break part; } };

            return 0;
            "#
        ),
        error("for part in parts self { if part.count() == 0 { break part; } }")
    );

    assert_eq!(
        leaving(
            r#"
            let mut total: u32 = 0;

            for part in parts self
            {
                let kept = part;

                total += kept.count();
            }

            return total;
            "#
        ),
        []
    );

    assert_goal_state_diagnostic_kind(
        compilation("module app; trait Empty { func run(); } @parts impl EmptyParts = T(Empty) { func run() { let found = for part in parts self { break part; }; } }").check_diagnostics(),
        DiagnosticKind::CheckingPartLeavesLoop,
    );
}

/// A trait whose implementations end, and how a type gets it from its parts.
const SIZE: &str = r#"
    module app;

    trait Size
    {
        func size() -> u32 executes(total);
    }

    impl NumberSize = u32(Size)
    {
        func size() -> u32 executes(total)
        {
            return 4;
        }
    }

    impl BoxSize = box T(Size) with(T: Size)
    {
        func size() -> u32 executes(total)
        {
            return (self.*).size();
        }
    }

    @parts
    impl SizeParts = T(Size)
    {
        func size() -> u32 executes(total)
        {
            let mut largest: u32 = 0;

            for part in parts self
            {
                let size = part.size();

                if size > largest
                {
                    largest = size;
                }
            }

            return largest;
        }
    }
"#;

#[test]
fn a_marked_implementation_ends_when_its_parts_do() {
    let errors = |source: &str| source_errors(&format!("{SIZE}\n{source}"));

    assert_eq!(
        errors(
            r#"
            @parts(Size)
            union Tree
            {
                Leaf(pos value: u32);
                Node(pos left: box Tree, pos right: box Tree);
            }

            @parts(Size)
            struct Pair
            {
                left: Tree;
                right: u32;
            }

            func size_of(pos pair: &Pair) -> u32 executes(total)
            {
                return pair.size();
            }
            "#
        ),
        []
    );

    // The size of a handle is the size of a loop, which is the size of its handle.
    assert_ne!(
        errors(
            r#"
            struct Handle {}

            @parts(Size)
            struct Loop
            {
                count: u32;
                handle: Handle;
            }

            impl HandleSize = Handle(Size)
            {
                func size() -> u32 executes(total)
                {
                    let whole = Loop { count = 1, handle = Handle {} };

                    return whole.size();
                }
            }
            "#
        ),
        []
    );
}

#[test]
fn a_using_declaration_for_a_directive_is_used() {
    let warnings = |usings: &str| {
        let compilation = compilation(&format!(
            r#"
            module shapes
            {{
                trait Counted {{ func count() -> u32; }}

                impl NumberCounted = u32(Counted) {{ func count() -> u32 {{ return 1; }} }}

                @parts
                impl CountedParts = T(Counted)
                {{
                    func count() -> u32
                    {{
                        let mut total: u32 = 0;

                        for part in parts self {{ total += part.count(); }}

                        return total;
                    }}
                }}
            }}

            module app
            {{
                {usings}

                @parts(shapes.Counted)
                struct Pair {{ left: u32; right: u32; }}
            }}
            "#
        ));

        diagnostic_kinds(compilation.check_diagnostics())
    };

    assert_eq!(warnings("using shapes.Counted;"), []);
    assert_eq!(warnings("using shapes;"), []);
}

#[test]
fn a_comparison_of_the_parts_that_leads_back_does_not_end() {
    assert_ne!(
        source_errors(
            r#"
            module app;

            struct Handle {}

            @parts(Equatable)
            struct Loop
            {
                count: u32;
                handle: Handle;
            }

            func compare<T>(pos left: &T, pos right: &T) -> bool
                with(T: Equatable<T>)
                executes(total)
            {
                return left.* == right.*;
            }

            impl HandleEquatable = Handle(Equatable<Handle>)
            {
                func equals(rhs: &Handle) -> bool executes(total)
                {
                    let left = Loop { count = 1, handle = Handle {} };
                    let right = Loop { count = 1, handle = Handle {} };

                    return compare(&left, &right);
                }
            }
            "#
        ),
        []
    );
}

#[test]
fn a_constant_uses_a_marked_implementation() {
    let compilation = compilation(
        r#"
        module app;

        trait Size
        {
            const func size() -> u32;
        }

        impl NumberSize = u32(Size)
        {
            const func size() -> u32 { return self; }
        }

        impl FlagSize = bool(Size)
        {
            const func size() -> u32 { return 100; }
        }

        @parts
        impl SizeParts = T(Size)
        {
            const func size() -> u32
            {
                let mut total: u32 = 0;

                for part in parts self
                {
                    total = total * 2 + part.size();
                }

                return total;
            }
        }

        @parts(Size)
        struct Pair
        {
            left: u32;
            flag: bool;
            right: u32;
        }

        @parts(Size)
        union Choice
        {
            Empty;
            Filled(pos pair: Pair, rest: u32);
        }

        const PAIR: u32 = (Pair { left = 1, flag = true, right = 3 }).size();
        const EMPTY: u32 = Choice.Empty.size();
        const FILLED: u32 = Choice.Filled(Pair { left = 1, flag = true, right = 3 }, rest = 5).size();
        "#,
    );

    assert_eq!(diagnostic_kinds(compilation.check_diagnostics()), []);

    let values = ["PAIR", "EMPTY", "FILLED"].map(|name| match source_constant_value(&compilation, name).kind() {
        ConstantValueKind::Integer(value) => value.to_u64(),
        value => panic!("{name} is an integer, not {value:?}"),
    });

    // 1 * 2 * 2 + 100 * 2 + 3 and 207 * 2 + 5
    assert_eq!(values, [Some(207), Some(0), Some(419)]);
}

#[test]
fn a_constant_knows_which_variant_a_union_has() {
    let compilation = compilation(
        r#"
        module app;

        using core;

        union Delivery
        {
            Pending;
            Sent(at: u32);
        }

        struct Parcel
        {
            weight: u32;
        }

        @layout(c, tag = none)
        union Native
        {
            Whole(value: u32);
            Half(value: u16);
        }

        const func index_of<T>(pos value: &T) -> u32
        {
            return match core.variant_index(value)
            {
                case ?index { yield index; }
                case none { yield 100; }
            };
        }

        const PENDING: u32 = index_of(&Delivery.Pending);
        const SENT: u32 = index_of(&Delivery.Sent(at = 7));
        const PARCEL: u32 = index_of(&Parcel { weight = 1 });
        const NATIVE: u32 = index_of(&Native.Half(value = 1));
        const BORROWED: u32 = index_of(&(&Delivery.Sent(at = 7)));
        "#,
    );

    assert_eq!(diagnostic_kinds(compilation.check_diagnostics()), []);

    let values = ["PENDING", "SENT", "PARCEL", "NATIVE", "BORROWED"].map(|name| {
        match source_constant_value(&compilation, name).kind() {
            ConstantValueKind::Integer(value) => value.to_u64(),
            value => panic!("{name} is an integer, not {value:?}"),
        }
    });

    assert_eq!(values, [Some(0), Some(1), Some(100), Some(100), Some(1)]);
}

#[test]
fn a_constant_does_not_know_which_variant_a_static_has() {
    let compilation = compilation(
        r#"
        module app;

        using core;

        union Delivery
        {
            Pending;
            Sent(at: u32);
        }

        static LAST: Delivery = Delivery.Sent(at = 3);
        static INDEX: u32? = core.variant_index(&LAST);
        "#,
    );

    assert_eq!(
        diagnostic_kinds(compilation.check_diagnostics()),
        [DiagnosticKind::CheckingInvalidConstantExpression]
    );
}

#[test]
fn a_constant_knows_the_names_of_a_value() {
    let compilation = compilation(
        r#"
        module app;

        using core;

        union Shape
        {
            Circle(pos radius: u32);
            Box(width: u32, height: u32);
        }

        struct Holder<T>
        {
            value: T;
        }

        @layout(c, tag = none)
        union Native
        {
            Whole(value: u32);
        }

        static STORED: Holder<u32> = Holder { value = 1 };

        const SHAPE: string? = core.type_name(&Shape.Circle(1));
        const BOX: string? = core.variant_name(&Shape.Box(width = 1, height = 2));
        const HEIGHT: string? = core.part_name(&Shape.Box(width = 1, height = 2), index = 1);
        const HOLDER: string? = core.type_name(&Holder<u8> { value = 1 });
        const ORDER: string? = core.variant_name(&Ordering.Greater);
        const NATIVE: string? = core.type_name(&Native.Whole(value = 1));

        static OF_STATIC: string? = core.type_name(&STORED);

        const RADIUS: string? = core.part_name(&Shape.Circle(1), index = 0);
        const BEHIND: string? = core.part_name(&Shape.Circle(1), index = 1);
        const ELEMENT: string? = core.part_name(&(1, 2), index = 0);
        const PAIR: string? = core.type_name(&(1, 2));
        const NUMBER: string? = core.type_name(&3);
        const STRUCT: string? = core.variant_name(&Holder<u8> { value = 1 });
        const WHOLE: string? = core.variant_name(&Native.Whole(value = 1));
        const VALUE: string? = core.part_name(&Native.Whole(value = 1), index = 0);
        "#,
    );

    assert_eq!(diagnostic_kinds(compilation.check_diagnostics()), []);

    let values = compilation.semantic_value_store().expect("the compilation has its values");

    for (constant, expected) in [
        ("SHAPE", "Shape"),
        ("BOX", "Box"),
        ("HEIGHT", "height"),
        ("HOLDER", "Holder"),
        ("ORDER", "Greater"),
        ("NATIVE", "Native"),
        ("NUMBER", "i32"),
    ] {
        let value = source_constant_value(&compilation, constant);

        let ConstantValueKind::NullablePresent(text) = value.kind() else {
            panic!("{constant} is {expected}, not {value:?}");
        };

        assert!(
            matches!(values.constant_value_data(*text).kind(), ConstantValueKind::String(text) if &**text == expected),
            "{constant} is {expected}"
        );
    }

    for constant in [
        "RADIUS", "BEHIND", "ELEMENT", "PAIR", "STRUCT", "WHOLE", "VALUE",
    ] {
        let value = source_constant_value(&compilation, constant);

        assert!(
            matches!(value.kind(), ConstantValueKind::NullableAbsent),
            "{constant} is none, not {value:?}"
        );
    }
}
