//! Whether a member of an implementation has the type that its trait asks for.

use bray_diagnostics::DiagnosticKind;

use super::support::fixtures::source_errors;

/// Returns the kind of each error in an implementation that gives `Fill<3>.fill` the type `provided` where the trait asks
/// for `required`.
fn error_kinds(required: &str, provided: &str) -> Vec<DiagnosticKind> {
    let source = format!(
        "module app;

        const SIZE: usize = 5;

        struct Buffer<T, const N: usize> {{ values: [T; N]; }}

        trait Fill<const N: usize>
        {{
            type Element;
            type List;

            func fill{required};
        }}

        struct Print {{}}

        impl Print(Fill<3>)
        {{
            type Element = bool;
            type List = [Element; 2];

            func fill{provided} {{ panic(\"never runs\"); }}
        }}"
    );

    source_errors(&source).into_iter().map(|(kind, _)| kind).collect()
}

#[test]
fn a_member_can_write_the_type_of_its_trait_in_another_way() {
    for (required, provided) in [
        ("() -> [usize; 5]", "() -> [usize; 5]"),
        ("() -> [usize; 5]", "() -> [usize; SIZE]"),
        ("() -> [usize; N]", "() -> [usize; 3]"),
        ("() -> [usize; N * 2]", "() -> [usize; 6]"),
        ("() -> ([usize; 2], bool)", "() -> ([usize; 2], bool)"),
        ("() -> [usize; 5]?", "() -> [usize; 5]"),
        ("() -> Buffer<usize, 5>", "() -> Buffer<usize, 5>"),
        ("(pos values: &[u8; 4])", "(pos values: &[u8; 4])"),
        ("(pos values: &[Self; 2])", "(pos values: &[Print; 2])"),
        (
            "<T, const M: usize>(pos values: &[T; M])",
            "<U, const K: usize>(pos values: &[U; K])",
        ),
        ("() -> [Element; 2]", "() -> [bool; 2]"),
        ("() -> (Element, bool)", "() -> (bool, Element)"),
        ("() -> List", "() -> [bool; 2]"),
    ] {
        assert_eq!(error_kinds(required, provided), [], "{required} as {provided}");
    }
}

#[test]
fn a_member_with_another_type_than_its_trait_asks_for_is_rejected() {
    for (required, provided) in [
        ("() -> [usize; 5]", "() -> [usize; 4]"),
        ("() -> [usize; 5]", "() -> [u32; 5]"),
        ("() -> [usize; N]", "() -> [usize; 5]"),
        ("() -> [Element; 2]", "() -> [u8; 2]"),
        ("(pos values: &[u8; 4])", "(pos values: &[u8; 5])"),
    ] {
        assert_eq!(
            error_kinds(required, provided),
            [DiagnosticKind::CheckingIncompatibleTraitFulfillment],
            "{required} as {provided}"
        );
    }
}

#[test]
fn a_type_member_of_another_use_of_the_trait_is_another_type() {
    let source = "module app;
        struct Bag {}
        trait Sized<const N: usize> { type Item; func item() -> Self(Sized<N>).Item; }
        impl BagSized = Bag(Sized<1>)
        {
            type Item = Bag(Sized<2>).Item;

            func item() -> u32 { return 1; }
        }";

    let kinds = source_errors(source).into_iter().map(|(kind, _)| kind).collect::<Vec<_>>();

    // The type has no implementation for the other use.
    assert_eq!(
        kinds,
        [
            DiagnosticKind::CheckingInapplicableMember,
            DiagnosticKind::CheckingIncompatibleTraitFulfillment
        ]
    );
}

#[test]
fn a_generic_implementation_can_name_the_constant_that_a_length_needs() {
    for (written, expected) in [
        ("N", vec![]),
        ("Row<K>(Filled).N", vec![]),
        ("K", vec![DiagnosticKind::CheckingIncompatibleTraitFulfillment]),
    ] {
        let source = format!(
            "module app;
             struct Row<const K: usize> {{}}
             trait Filled {{ const N: usize; func bytes() -> [u8; N]; }}
             impl RowFilled = Row<K>(Filled)
             {{
                 const N: usize = K + 1;

                 func bytes() -> [u8; {written}] {{ return [0; {written}]; }}
             }}"
        );

        let kinds = source_errors(&source).into_iter().map(|(kind, _)| kind).collect::<Vec<_>>();

        assert_eq!(kinds, expected, "{written}");
    }
}

#[test]
fn a_generic_member_of_a_trait_uses_the_types_of_its_receiver() {
    let source = r#"module app;

        trait Sink
        {
            type Failure;

            func required<Value>(pos value: &Value) -> Result<&Self, Failure>;

            func generic<Value>(pos value: &Value, other: &Self) -> Result<unit, Failure>
            {
                _ = value;
                _ = other;

                return Ok(unit);
            }

            func pair<Value>(pos value: &Value, failure: Failure? = none) -> Failure?
            {
                _ = value;

                return failure;
            }
        }

        struct Counter {}

        impl CounterSink = Counter(Sink)
        {
            type Failure = i32;

            func required<Value>(pos value: &Value) -> Result<&Self, Failure>
            {
                _ = value;

                return Ok(&self);
            }
        }

        func open<S>(pos sink: &S) -> Result<unit, S(Sink).Failure>
            with(S: Sink)
        {
            let first: Result<unit, S(Sink).Failure> = sink.generic(&5, other = sink);

            try first;

            return sink(Sink).generic(&"text", other = sink);
        }

        func known<S>(pos sink: &S) -> i32?
            with(S: Sink, S(Sink).Failure == i32)
        {
            return sink.pair(&5, failure = 3);
        }

        func closed(pos counter: &Counter)
        {
            let first: Result<unit, i32> = counter.generic(&5, other = counter);
            let second: Result<unit, i32> = counter(Sink).generic(&5, other = counter);
            let third: Result<&Counter, i32> = counter.required(&5);
            let fourth: i32? = counter.pair(&5, failure = 7);
            let fifth: Result<unit, i32> = open(counter);
        }"#;

    assert_eq!(source_errors(source), []);
}

#[test]
fn the_conditions_of_a_generic_member_of_a_trait_use_the_constants_of_its_receiver() {
    for (argument, expected) in [
        ("3", &[][..]),
        ("4", &[DiagnosticKind::CheckingRequirementNotProven]),
    ] {
        let source = format!(
            "module app;

            trait Source
            {{
                const N: usize;

                func take<V>(pos value: &V, pos index: usize) -> usize
                    requires(index < N)
                    ensures(result == N)
                {{
                    _ = value;

                    return N;
                }}
            }}

            struct Four {{}}

            impl FourSource = Four(Source) {{ const N: usize = 4; }}

            func needs_four(pos count: usize) requires(count == 4) {{ _ = count; }}

            func closed(pos source: &Four) {{ needs_four(source.take(&true, {argument})); }}

            func open<S>(pos source: &S, pos index: usize) -> usize
                with(S: Source)
                requires(index < S(Source).N)
            {{
                return source.take(&true, index);
            }}"
        );

        let kinds = source_errors(&source).into_iter().map(|(kind, _)| kind).collect::<Vec<_>>();

        assert_eq!(kinds, expected, "{argument}");
    }
}

#[test]
fn the_conditional_promises_of_a_trait_member_use_the_constants_of_its_receiver() {
    for (count, expected) in [
        ("4", &[][..]),
        ("5", &[DiagnosticKind::CheckingRequirementNotProven; 2]),
    ] {
        let source = format!(
            "module app;

            trait Source
            {{
                const N: usize;

                func plain() -> usize
                    when(N == 4) {{ ensures(result == 4) }}
                {{
                    return N;
                }}

                func take<V>(pos value: &V) -> usize
                    when(N == 4) {{ ensures(result == 4) }}
                {{
                    _ = value;

                    return N;
                }}
            }}

            struct Counted {{}}

            impl CountedSource = Counted(Source) {{ const N: usize = {count}; }}

            func needs_four(pos count: usize) requires(count == 4) {{ _ = count; }}

            func closed(pos source: &Counted)
            {{
                needs_four(source.plain());
                needs_four(source.take(&true));
            }}

            func open<S>(pos source: &S)
                with(S: Source, S(Source).N == 4)
            {{
                needs_four(source.plain());
                needs_four(source.take(&true));
            }}"
        );

        let kinds = source_errors(&source).into_iter().map(|(kind, _)| kind).collect::<Vec<_>>();

        assert_eq!(kinds, expected, "{count}");
    }
}

#[test]
fn a_default_value_uses_the_constants_of_the_receiver() {
    for (other, promised, expected) in [
        ("O", "O(Size).N", &[][..]),
        ("O", "N", &[DiagnosticKind::CheckingPostconditionNotProven]),
        ("Nine", "Nine(Size).N", &[]),
        ("Nine", "N", &[DiagnosticKind::CheckingPostconditionNotProven]),
    ] {
        let source = format!(
            "module app;

            trait Size
            {{
                const N: usize;

                func plain(count: usize = N) -> usize
                    ensures(result == count)
                {{
                    return count;
                }}

                func of<O>(pos other: &{other}) -> usize
                    with(O: Size)
                    ensures(result == {promised})
                {{
                    return other.plain();
                }}
            }}

            struct Nine {{}}

            impl NineSize = Nine(Size) {{ const N: usize = 9; }}"
        );

        let kinds = source_errors(&source).into_iter().map(|(kind, _)| kind).collect::<Vec<_>>();

        assert_eq!(kinds, expected, "{other} {promised}");
    }
}
