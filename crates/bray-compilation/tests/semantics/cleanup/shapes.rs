use crate::test_support::compilation;
use bray_diagnostics::{DiagnosticKind, DiagnosticLabelKind, DiagnosticNoteKind};

/// A chain of types that all differ ends, however long it is, also when the same generic types hold its links.
#[test]
fn values_of_deeply_nested_types_have_no_depth_limit() {
    const DEPTH: usize = 600;

    let structs = (0..DEPTH)
        .map(|level| format!("struct Level{level} {{ next: Link<Level{}>?; }}\n", level + 1))
        .collect::<String>();

    let application = compilation(&format!(
        "module app;\nstruct Link<T> {{ target: box T; }}\n{structs}struct Level{DEPTH} {{ value: i32; }}\n\
         func discard<T>(pos value: T) with(disposable<T>()) {{}}\n\
         func main() {{ let first: Level0 = {{ next = none }}; discard<Level0>(first); }}"
    ));

    let diagnostics = application.check_diagnostics();

    assert!(diagnostics.is_empty(), "{diagnostics:?}");
}

/// Every struct holds the next one inline, so its representation needs the representations of all later ones.
#[test]
fn inline_representations_have_no_depth_limit() {
    const DEPTH: usize = 1_000;

    let structs = (0..DEPTH)
        .map(|level| format!("struct Level{level} {{ next: Level{}; }}\n", level + 1))
        .collect::<String>();

    let application = compilation(&format!("module app;\n{structs}struct Level{DEPTH} {{ value: i32; }}"));
    let diagnostics = application.check_diagnostics();

    assert!(diagnostics.is_empty(), "{diagnostics:?}");
}

/// Constants aren't followed where a type is declared, so a type that only grows in a constant is reported at its uses.
#[test]
fn values_of_types_that_grow_in_a_constant_are_reported() {
    for consume in ["", "discard<Node<0>>(node);"] {
        let application = compilation(&format!(
            r#"
            module app;

            struct Node<const N: usize>
            {{
                next: (box Node<N + 1>)?;
            }}

            func discard<T>(pos value: T) with(disposable<T>()) {{}}

            func main()
            {{
                let node: Node<0> =
                {{
                    next = none
                }};

                {consume}
            }}
            "#,
        ));

        let diagnostics = application.check_diagnostics();

        let endless = diagnostics
            .iter()
            .find(|diagnostic| diagnostic.kind() == DiagnosticKind::CheckingEndlessType)
            .unwrap_or_else(|| panic!("a value of an endless type must be reported: {diagnostics:?}"));

        assert!(endless.primary_span().is_some());

        assert_eq!(endless.labels()[0].kind(), DiagnosticLabelKind::EndlessType);

        assert_eq!(endless.notes()[0].kind(), DiagnosticNoteKind::ContainSameOrSmallerTypes);
    }
}

/// A trait implementation selects the type of the part, so the declaration doesn't show that the types grow. No larger
/// version contains an earlier one.
#[test]
fn values_of_types_that_grow_in_every_argument_are_reported() {
    let application = compilation(
        r#"
        module app;

        trait Kind { type Child; }

        struct Pair<X, Y> {}
        impl PairKind = Pair<X, Y>(Kind) { type Child = Tree<Pair<(X,), (Y,)>>; }
        struct Tree<K> with(K: Kind) { next: (box K(Kind).Child)?; }

        func has_next(pos tree: &Tree<Pair<i32, u32>>) -> bool
        {
            return tree.next matches ?_;
        }

        func main()
        {
            let tree: Tree<Pair<i32, u32>> =
            {
                next = none
            };
        }
        "#,
    );

    let diagnostics = application.check_diagnostics();

    assert!(
        diagnostics
            .iter()
            .any(|diagnostic| diagnostic.kind() == DiagnosticKind::CheckingEndlessType),
        "{diagnostics:?}"
    );
}

#[test]
fn a_body_can_read_a_type_with_two_parts_that_grow_endlessly() {
    let application = compilation(
        r#"
        module app;

        trait Kind { type Item; type Child; }

        struct Left<X, Y> {}
        struct Right<X, Y> {}

        impl LeftKind = Left<X, Y>(Kind)
        {
            type Item = u32;
            type Child = (Tree<Left<Left<X, Y>, Y>>, Tree<Left<Right<X, Y>, Y>>);
        }

        struct Tree<K> with(K: Kind)
        {
            item: K(Kind).Item;
            next: (box K(Kind).Child)?;
        }

        func first(pos tree: &Tree<Left<i32, i32>>) -> &u32
        {
            return &tree.item;
        }
        "#,
    );

    bray_testing::assert_diagnostic_free(application.check_diagnostics(), true, "");
}

#[test]
fn exact_recursive_cleanup_shapes_close_without_expanding_forever() {
    let application = compilation(
        r#"
        module app;

        struct Node<T>
        {
            next: (box Node<T>)?;
        }

        func discard<T>(pos value: T) with(disposable<T>()) {}

        func main()
        {
            let node: Node<i32> =
            {
                next = none
            };

            discard<Node<i32>>(node);
        }
        "#,
    );

    let diagnostics = application.check_diagnostics();

    assert!(diagnostics.is_empty(), "{diagnostics:?}");
}

#[test]
fn a_recursive_type_is_disposable_only_when_its_later_substitutions_are() {
    for (payload, valid) in [("Owner", false), ("Future<unit>", false), ("u64", true)] {
        let application = compilation(&format!(
            r#"
            module app;

            struct Owner
            {{
                async finalize() {{}}
            }}

            struct Node<T, U>
            {{
                value: T;
                next: (box Node<U, U>)?;
            }}

            func discard<T>(pos value: T) with(disposable<T>()) {{}}

            async func main()
            {{
                let node: Node<i32, {payload}> =
                {{
                    value = 1,
                    next = none
                }};

                discard<Node<i32, {payload}>>(node);
            }}
            "#,
        ));

        let diagnostics = application.check_diagnostics();

        if valid {
            assert!(diagnostics.is_empty(), "{diagnostics:?}");
        } else {
            bray_testing::assert_goal_state_diagnostic_kind(
                diagnostics,
                DiagnosticKind::CheckingTypeConditionNotSatisfied,
            );
        }
    }
}
