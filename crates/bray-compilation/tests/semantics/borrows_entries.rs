use bray_compilation::Compilation;
use bray_diagnostics::DiagnosticKind;
use bray_testing::assert_goal_state_diagnostic_kind;

use crate::test_support::compilation;

const PAIR: &str = r#"
    module app;

    struct Inner { mut id: i32; }
    struct Pair { mut left: Inner; mut right: Inner; }
"#;

fn assert_accepted(source: &str) {
    let application = checked(source);
    let diagnostics = application.check_diagnostics();

    assert!(!diagnostics.has_errors(), "{source}: {diagnostics:#?}");
}

fn checked(source: &str) -> Compilation {
    compilation(&format!("{PAIR}{source}"))
}

#[test]
fn a_shared_entry_on_a_mutable_input_lets_the_caller_read_the_part_while_the_result_lives() {
    for (changed, valid) in [
        ("let read: i32 = pair.left.id;", true),
        ("pair.right.id = 2;", true),
        ("pair.left.id = 2;", false),
    ] {
        let source = format!(
            r#"
            func left(pos pair: &mut Pair) -> &Inner borrows(&pair.left) {{ return &pair.left; }}
            func caller(pos pair: &mut Pair) -> i32
            {{
                let part = left(pair);

                {changed}

                return part.id;
            }}
            "#
        );

        if valid {
            assert_accepted(&source);
        } else {
            assert_goal_state_diagnostic_kind(
                checked(&source).check_diagnostics(),
                DiagnosticKind::CheckingConflictingBorrow,
            );
        }
    }
}

#[test]
fn a_body_keeps_only_a_shared_borrow_of_a_part_that_a_shared_entry_names() {
    assert_accepted("func left(pos pair: &mut Pair) -> &Inner borrows(&pair.left) { return &pair.left; }");

    assert_goal_state_diagnostic_kind(
        checked("func left(pos pair: &mut Pair) -> &mut Inner borrows(&pair.left) { return &mut pair.left; }")
            .check_diagnostics(),
        DiagnosticKind::CheckingUndeclaredResultBorrow,
    );
}

#[test]
fn a_borrow_inside_another_version_of_the_same_type_needs_an_entry() {
    // Only the implementations say that the inner tree holds a borrow. Its type argument is the same for each of them.
    for (item, inner_child, child) in [
        ("&Inner", "u8", "(box K(Kind).Child)?"),
        ("&Inner", "u8", "K(Kind).Child"),
        ("&Inner", "u8", "core.memory.OwnedPointer<K(Kind).Child>"),
        // The borrow lies one version further in.
        ("u32", "Tree<Last>", "K(Kind).Child"),
    ] {
        let source = format!(
            r#"
            using core.memory;

            trait Kind {{ type Item; type Child; }}

            struct Outside {{}}
            struct Inside {{}}
            struct Last {{}}

            impl Outside(Kind) {{ type Item = u32; type Child = Tree<Inside>; }}
            impl Inside(Kind) {{ type Item = {item}; type Child = {inner_child}; }}
            impl Last(Kind) {{ type Item = &Inner; type Child = u8; }}

            struct Tree<K> with(K: Kind) {{ item: K(Kind).Item; child: {child}; }}

            func child(pos tree: &Tree<Outside>) -> &Inner borrows() {{ return found(tree); }}
            func found(pos tree: &Tree<Outside>) -> &Inner borrows(tree.*) {{ panic("missing"); }}
            "#
        );

        assert_goal_state_diagnostic_kind(
            checked(&source).check_diagnostics(),
            DiagnosticKind::CheckingUndeclaredResultBorrow,
        );
    }
}

#[test]
fn a_type_with_many_versions_of_itself_can_hold_no_borrow() {
    let levels = (0..40)
        .map(|level| format!("impl Mark<{level}>(Kind) {{ type Child = Level<{}>; }}\n", level + 1))
        .collect::<String>();

    assert_accepted(&format!(
        r#"
        trait Kind {{ type Child; }}

        struct Mark<const N: usize> {{}}

        {levels}
        impl Mark<40>(Kind) {{ type Child = u8; }}

        struct Level<const N: usize> with(Mark<N>: Kind)
        {{
            mut count: usize;
            child: (box Mark<N>(Kind).Child)?;
        }}

        func first(pos level: &Level<0>) -> &Inner borrows() {{ return found(level); }}
        func found(pos level: &Level<0>) -> &Inner borrows(level.*) {{ panic("missing"); }}
        "#
    ));
}

#[test]
fn an_entry_cannot_borrow_mutably_what_the_call_is_lent_shared() {
    for declaration in [
        "func left(pos pair: &Pair) -> &Inner borrows(&mut pair.left) { return &pair.left; }",
        "func whole(pos pair: &Pair) -> &Pair borrows(&mut pair) { return pair; }",
    ] {
        assert_goal_state_diagnostic_kind(
            checked(declaration).check_diagnostics(),
            DiagnosticKind::CheckingBorrowsEntryMutableThroughShared,
        );
    }
}

#[test]
fn an_entry_cannot_borrow_an_input_that_the_call_owns() {
    assert_goal_state_diagnostic_kind(
        checked("func left(pos pair: Pair) -> i32 borrows(&pair.left) { return pair.left.id; }").check_diagnostics(),
        DiagnosticKind::CheckingBorrowsEntryOwnedInput,
    );
}

#[test]
fn an_entry_through_a_raw_pointer_names_the_value_stored_where_it_points() {
    for (entry, valid) in [("pointer.*", true), ("pointer", false)] {
        let source = format!(
            r#"
            trusted module app;

            using core.memory;

            struct Bytes {{ mut address: DataPointer<u8>; }}
            @link(name = "native")
            @symbol(name = "pointer_to")
            extern func pointer_to<T>(pos storage: &T) -> DataPointer<T>;
            @link(name = "native")
            @symbol(name = "read")
            extern trusted func read<T>(pos pointer: DataPointer<T>) -> T borrows({entry});
            trusted func copy(pos bytes: Bytes) -> Bytes borrows(bytes)
            {{
                let local: Bytes = bytes;

                return read<Bytes>(pointer_to<Bytes>(&local));
            }}
            "#
        );

        let application = compilation(&source);
        let diagnostics = application.check_diagnostics();

        if valid {
            assert!(!diagnostics.has_errors(), "{entry}: {diagnostics:#?}");
        } else {
            assert_goal_state_diagnostic_kind(diagnostics, DiagnosticKind::CheckingEscapingStorageDependency);
        }
    }
}

/// What a pointer was made from isn't stored where it points.
#[test]
fn an_entry_through_a_raw_pointer_from_a_callable_value_leaves_out_what_the_call_got() {
    let source = r#"
        trusted module app;

        using core.memory;

        struct Bytes { mut address: DataPointer<u8>; }
        struct Selection { address: usize; }
        @link(name = "native")
        @symbol(name = "pointer_to")
        extern func pointer_to(pos selection: &Selection) -> DataPointer<Bytes>;
        @link(name = "native")
        @symbol(name = "read")
        extern trusted func read<T>(pos pointer: DataPointer<T>) -> T borrows(pointer.*);

        trusted func selected(pos selection: &Selection) -> Bytes borrows()
        {
            let pointer = lambda(pos selection: &Selection) -> DataPointer<Bytes>
            {
                return pointer_to(selection);
            };

            return read<Bytes>(pointer(selection));
        }
    "#;

    let application = compilation(source);
    let diagnostics = application.check_diagnostics();

    assert!(!diagnostics.has_errors(), "{diagnostics:#?}");
}

#[test]
fn an_entry_that_names_a_static_or_external_ties_the_result_to_no_input() {
    for entries in [
        "DEFAULT",
        "&DEFAULT",
        "&DEFAULT.left",
        "app.DEFAULT.left",
        "external",
        "inner, &DEFAULT",
    ] {
        let names_input = entries.starts_with("inner");

        let result = if names_input {
            "inner"
        } else {
            "&DEFAULT.left"
        };

        let source = format!(
            r#"
            static DEFAULT: Pair = {{ left = {{ id = 1 }}, right = {{ id = 2 }} }};
            func left(pos inner: &Inner) -> &Inner borrows({entries}) {{ return {result}; }}
            func caller(pos pair: &mut Pair) -> i32
            {{
                let part = left(&pair.left);

                pair.left.id = 2;

                return part.id;
            }}
            "#
        );

        if names_input {
            assert_goal_state_diagnostic_kind(
                checked(&source).check_diagnostics(),
                DiagnosticKind::CheckingConflictingBorrow,
            );
        } else {
            assert_accepted(&source);
        }
    }
}

#[test]
fn an_entry_cannot_borrow_a_static_mutably() {
    assert_goal_state_diagnostic_kind(
        checked(
            r#"
            static DEFAULT: Inner = { id = 1 };
            func shared() -> &Inner borrows(&mut DEFAULT) { return &DEFAULT; }
            "#,
        )
        .check_diagnostics(),
        DiagnosticKind::CheckingBorrowsEntryMutableThroughShared,
    );
}

#[test]
fn a_result_borrows_only_the_elements_that_an_entry_names() {
    const ELEMENTS: &str = r#"
        struct Rows { mut rows: &mut [Inner; 3]; }

        func trade(pos holder: &mut Rows) {}
        func keeps(pos holder: &mut Rows) -> &mut Inner borrows(&mut holder.rows[0]) { return &mut holder.rows[0]; }
        func first(pos items: &mut [Inner; 3]) -> &mut Inner borrows(&mut items[0]) { return &mut items[0]; }
    "#;

    let mutable = "pos items: &mut [Inner; 3]";
    let shared = "pos items: &[Inner; 3]";
    let indexed = "pos items: &mut [Inner; 3], pos index: usize, pos other: usize";
    let nested = "pos holder: &mut Rows";

    for (inputs, result, entries, body, valid) in [
        (mutable, "&mut Inner", "&mut items[0]", "return &mut items[0];", true),
        (mutable, "&mut Inner", "&mut items[0]", "return &mut items[1];", false),
        (shared, "&Inner", "&items[0]", "return &items[0];", true),
        (shared, "&Inner", "&items[0]", "return &items[1];", false),
        (indexed, "&mut Inner", "&mut items[index]", "return &mut items[index];", true),
        (indexed, "&mut Inner", "&mut items[index]", "return &mut items[other];", false),
        (mutable, "&mut [Inner]", "&mut items[1..]", "return &mut items[1..];", true),
        (mutable, "&mut [Inner]", "&mut items[1..]", "return &mut items[0..];", false),
        (mutable, "&mut Inner", "&mut items[1..]", "return &mut items[2];", true),
        (mutable, "&mut i32", "&mut items[1].id", "return &mut items[1].id;", true),
        (mutable, "&mut i32", "&mut items[1].id", "return &mut items[2].id;", false),
        (nested, "&mut Inner", "&mut holder.rows[1]", "return &mut holder.rows[1];", true),
        (
            nested,
            "&mut Inner",
            "&mut holder.rows[1]",
            "return &mut holder.rows[0];",
            false,
        ),
        // Any entry can have the element, but only with the kind of borrow that it names.
        (
            indexed,
            "&mut Inner",
            "&mut items[0], &mut items[2]",
            "if index < other { return &mut items[0]; } return &mut items[2];",
            true,
        ),
        (
            indexed,
            "&mut Inner",
            "&mut items[0], &mut items[2]",
            "if index < other { return &mut items[0]; } return &mut items[1];",
            false,
        ),
        (
            mutable,
            "&mut Inner",
            "&items[0], &mut items[1]",
            "return &mut items[0];",
            false,
        ),
        (mutable, "&mut Inner", "items", "return &mut items[1];", true),
        // The borrow can go through a variable, a nullable value or another call.
        (
            mutable,
            "&mut Inner",
            "&mut items[1]",
            "let whole = items; return &mut whole[1];",
            true,
        ),
        (
            mutable,
            "&mut Inner",
            "&mut items[1]",
            "let whole = items; return &mut whole[0];",
            false,
        ),
        (shared, "&Inner", "&items[1]", "let whole = items; return &whole[0];", false),
        (
            indexed,
            "(&mut Inner)?",
            "&mut items[1]",
            "if index < other { return &mut items[1]; } return none;",
            true,
        ),
        (
            indexed,
            "(&mut Inner)?",
            "&mut items[1]",
            "if index < other { return &mut items[0]; } return none;",
            false,
        ),
        (mutable, "&mut Inner", "&mut items[0]", "return first(items);", true),
        // Only a change before the borrow can put another reference on the way to it.
        (
            nested,
            "&mut Inner",
            "&mut holder.rows[0]",
            "let item = keeps(holder); item.id = 1; return item;",
            true,
        ),
        (
            nested,
            "&mut Inner",
            "&mut holder.rows[0]",
            "trade(holder); return &mut holder.rows[0];",
            false,
        ),
        (mutable, "&mut Inner", "&mut items[1]", "return first(items);", false),
    ] {
        let requires = if inputs == indexed {
            "requires(index < 3, other < 3)"
        } else {
            ""
        };

        let source = format!("{ELEMENTS} func body({inputs}) -> {result} {requires} borrows({entries}) {{ {body} }}");

        if valid {
            assert_accepted(&source);
        } else {
            assert_goal_state_diagnostic_kind(
                checked(&source).check_diagnostics(),
                DiagnosticKind::CheckingUndeclaredResultBorrow,
            );
        }
    }
}

#[test]
fn an_entry_can_name_a_part_behind_a_stored_borrow_that_holds_borrows() {
    const DECLARATIONS: &str = "
        struct Two { mut a: &Inner; mut b: &Inner; }
        struct Rows { mut rows: &mut [Two; 3]; }
        struct Single { mut two: &mut Two; }
        struct Keeper { mut two: &mut Two; mut inner: &Inner; }

        func row(pos rows: &mut Rows) -> &mut Two borrows(&mut rows.rows[0]) { return &mut rows.rows[0]; }
    ";

    let rows = "pos rows: &mut Rows";
    let single = "pos single: &mut Single";
    let kept = "pos single: &mut Single, pos keeper: &mut Keeper";

    for (inputs, result, entries, body) in [
        (rows, "&mut Two", "&mut rows.rows[0]", "return &mut rows.rows[0];"),
        (
            rows,
            "&mut Two",
            "&mut rows.rows[0]",
            "let two = row(rows); two.a = two.b; return two;",
        ),
        ("pos rows: Rows", "&mut Two", "&mut rows.rows[0]", "return &mut rows.rows[0];"),
        (single, "&mut Two", "&mut single.two.*", "return &mut single.two.*;"),
        (single, "&Two", "&single.two.*", "return &single.two.*;"),
        (single, "&mut &Inner", "&mut single.two.a", "return &mut single.two.a;"),
        (
            kept,
            "&mut Two",
            "&mut single.two.*",
            "keeper.inner = single.two.a; return &mut single.two.*;",
        ),
    ] {
        assert_accepted(&format!(
            "{DECLARATIONS} func body({inputs}) -> {result} borrows({entries}) {{ {body} }}"
        ));
    }

    let kept_in_result = DiagnosticKind::CheckingUndeclaredResultBorrow;
    let stored = DiagnosticKind::CheckingStoredLentBorrow;

    for (inputs, result, entries, body, error) in [
        (single, "&mut Two", "&single.two.*", "return &mut single.two.*;", kept_in_result),
        (single, "&mut Single", "&mut single.two.*", "return single;", kept_in_result),
        (
            kept,
            "&mut Two",
            "&mut single.two.*",
            "keeper.two = &mut single.two.*; return &mut single.two.*;",
            stored,
        ),
    ] {
        let source = format!("{DECLARATIONS} func body({inputs}) -> {result} borrows({entries}) {{ {body} }}");

        assert_goal_state_diagnostic_kind(checked(&source).check_diagnostics(), error);
    }
}

#[test]
fn an_entry_for_all_elements_lets_the_result_keep_what_any_of_them_holds() {
    const DECLARATIONS: &str = "
        struct View { items: &[&Inner]; index: usize; }
        struct Holder { item: &Inner; }
    ";

    let items = "pos items: &[&Inner], pos index: usize";

    for (inputs, result, entries, body) in [
        (items, "&Inner", "items[..]", "return items[index];"),
        (
            items,
            "&Inner",
            "items[..]",
            "let mut best = items[0]; for item in items.* { if item.id > best.id { best = item.*; } } return best;",
        ),
        (
            items,
            "&Inner",
            "items[..]",
            "let shown = View { items = items, index = index }; return shown.items[shown.index];",
        ),
        (
            items,
            "(&Inner, i32)",
            "items[..]",
            "for item in items.* { return (item.*, 1); } return (items[0], 0);",
        ),
        (
            items,
            "Holder",
            "items[..]",
            "for item in items.* { return { item = item.* }; } return { item = items[0] };",
        ),
        (
            "pos shown: &View, pos items: &[&Inner], pos index: usize",
            "&Inner",
            "shown.items[..]",
            "if shown.items.length() > index { return shown.items[index]; } return shown.items[0];",
        ),
    ] {
        assert_accepted(&format!(
            "{DECLARATIONS} func body({inputs}) -> {result} requires(items.length() > index) borrows({entries}) {{ {body} }}"
        ));
    }

    for (result, entries, body) in [
        // The elements themselves belong to the caller's sequence.
        ("&&Inner", "items[..]", "return &items[0];"),
        ("&[&Inner]", "items[..]", "return items;"),
        ("&Inner", "items[1..]", "return items[0];"),
        (
            "&Inner",
            "items[1..]",
            "let mut best = items[1]; for item in items.* { best = item.*; } return best;",
        ),
    ] {
        let source = format!(
            "{DECLARATIONS} func body({items}) -> {result} requires(items.length() > 1) borrows({entries}) {{ {body} }}"
        );

        assert_goal_state_diagnostic_kind(
            checked(&source).check_diagnostics(),
            DiagnosticKind::CheckingUndeclaredResultBorrow,
        );
    }
}

#[test]
fn a_result_can_come_from_an_array_that_holds_an_input_with_borrows() {
    const DECLARATIONS: &str = "
        struct Two { mut a: &Inner; mut b: &Inner; }

        func first(pos rows: &[&Two]) -> &Two borrows(rows[..]) { return rows[0]; }
    ";

    for body in [
        "for row in rows { return row.*; } return two;",
        "for row in rows[..] { return row.*; } return two;",
        "return first(&rows[..]);",
        "return rows[0];",
    ] {
        assert_accepted(&format!(
            "{DECLARATIONS} func body(pos two: &Two) -> &Two {{ let rows: [&Two; 1] = [two]; {body} }}"
        ));
    }

    assert_goal_state_diagnostic_kind(
        checked(&format!(
            "{DECLARATIONS} func body(pos two: &Two, pos other: &Two) -> &Two borrows(other)
            {{
                let rows: [&Two; 1] = [two];
                return first(&rows[..]);
            }}"
        ))
        .check_diagnostics(),
        DiagnosticKind::CheckingUndeclaredResultBorrow,
    );
}

#[test]
fn a_result_borrows_only_the_element_of_a_static_that_an_entry_names() {
    let source = |result: &str| {
        format!(
            r#"
                using core.atomic;

                static CELLS: [core.atomic.Atomic<usize>; 2] =
                    [core.atomic.initialize<usize>(0), core.atomic.initialize<usize>(0)];

                func cell() -> &core.atomic.Atomic<usize> borrows(&CELLS[1]) {{ return &CELLS[{result}]; }}
            "#
        )
    };

    assert_accepted(&source("1"));

    assert_goal_state_diagnostic_kind(
        checked(&source("0")).check_diagnostics(),
        DiagnosticKind::CheckingUnnamedStaticInResult,
    );
}
