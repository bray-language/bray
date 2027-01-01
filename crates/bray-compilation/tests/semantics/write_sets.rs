use bray_diagnostics::{DiagnosticKind, DiagnosticLabelKind, DiagnosticNoteKind, SeverityKind};
use bray_testing::assert_goal_state_diagnostic_kind;

use super::call_requirements::unproven_calls;
use super::execution_promises::assert_broken;
use super::test_support::compilation;

const DECLARATIONS: &str = r#"
    trusted module app;

    trusted predicate witnessed();

    using core.atomic;

    struct Cell { mut value: i64; }
    struct Pair { mut first: Cell; mut second: Cell; }
    struct Link { target: &mut Cell; }
    struct Quiet { id: i64; destruct() writes() {} }
    struct Loud { id: i64; destruct() {} }
    struct Holder { mut loud: Loud; }

    static COUNT: core.atomic.Atomic<usize> = core.atomic.initialize<usize>(0);

    func anything(pos cell: &mut Cell) {}
    func sets(pos cell: &mut Cell) writes(cell) { cell.value = 2; }
    func shows(pos cell: &Cell) writes(external) {}
    func looks(pos cell: &Cell) writes() {}
    func unchanged(pos value: i64) -> i64 executes(pure, total) { return value; }
    const func places(pos cell: &mut Cell, pos value: i64) { cell.value = value; }
"#;

/// Returns the errors of a body with the source that each one points at, in source order.
fn errors(body: &str) -> Vec<(DiagnosticKind, String)> {
    let source = format!("{DECLARATIONS}{body}");
    let compilation = compilation(&source);
    let diagnostics = compilation.check_diagnostics();

    let mut errors = diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.severity() == SeverityKind::Error)
        .map(|diagnostic| {
            let range = compilation
                .text_span(diagnostic.primary_span().expect("an error has a source"))
                .range();

            let text = range.slice_str(&source).expect("an error lies in the source");

            if matches!(
                diagnostic.kind(),
                DiagnosticKind::CheckingWriteSetExceeded | DiagnosticKind::CheckingConstantWritesOutside
            ) {
                bray_testing::assert_goal_state_diagnostic(diagnostic);
            }

            if diagnostic.kind() == DiagnosticKind::CheckingWriteSetExceeded {
                assert!(
                    diagnostic
                        .labels()
                        .iter()
                        .any(|label| label.kind() == DiagnosticLabelKind::WriteSetLimit),
                    "{diagnostic:?}"
                );
            }

            (range.start(), diagnostic.kind(), text.to_owned())
        })
        .collect::<Vec<_>>();

    errors.sort_by_key(|(start, ..)| *start);

    errors.into_iter().map(|(_, kind, text)| (kind, text)).collect()
}

/// Checks a body and compares what exceeds a write set, in source order.
fn assert_exceeded(body: &str, expected: &[&str]) {
    let expected = expected
        .iter()
        .map(|source| (DiagnosticKind::CheckingWriteSetExceeded, (*source).to_owned()))
        .collect::<Vec<_>>();

    assert_eq!(errors(body), expected, "{body}");
}

#[test]
fn a_body_changes_only_what_its_clause_names() {
    assert_exceeded(
        r#"
            func named(pos cell: &mut Cell, pos other: &mut Cell) writes(cell) { cell.value = other.value; }
            func unnamed(pos cell: &mut Cell, pos other: &mut Cell) writes(cell) { other.value = 1; }
            func nothing(pos cell: &mut Cell) writes() { cell.value = 1; }

            func own(pos start: i64) -> i64 writes()
            {
                let mut cell = Cell { value = start };

                sets(&mut cell);

                return cell.value;
            }

            func held(pos link: Link, pos other: &mut Cell) writes(link) { link.target.value = other.value; }
            func chosen(pos cell: &mut Cell, pos other: &mut Cell, pos first: bool) writes(cell)
            {
                let spot = if first { yield cell; } else { yield other; };

                spot.value = 4;
            }
        "#,
        &["other.value = 1", "cell.value = 1", "spot.value = 4"],
    );
}

#[test]
fn a_body_calls_only_what_stays_in_its_write_set() {
    assert_exceeded(
        r#"
            func given(pos cell: &mut Cell) writes(cell) { sets(cell); places(cell, unchanged(3)); }
            func other_input(pos cell: &mut Cell, pos other: &mut Cell) writes(cell) { sets(other); }
            func other_const(pos cell: &mut Cell, pos other: &mut Cell) writes(cell) { places(other, 3); }
            func unlimited(pos cell: &mut Cell) writes(cell) { anything(cell); }
            func outside(pos cell: &Cell) writes() { looks(cell); shows(cell); }
            func allowed(pos cell: &Cell) writes(external) { shows(cell); }
            func value(pos cell: &mut Cell, pos run: func(pos cell: &mut Cell)) writes(cell) { run(cell); }
            func pure_value(pos cell: &Cell, pos run: func(pos cell: &Cell) executes(pure)) writes() { run(cell); }
        "#,
        &[
            "sets(other)",
            "places(other, 3)",
            "anything(cell)",
            "shows(cell)",
            "run(cell)",
        ],
    );
}

#[test]
fn a_caller_keeps_what_it_knows_about_storage_outside_the_write_set() {
    let source = r#"
        module app;

        struct State { mut ready: bool; }
        struct Both { mut first: State; mut second: State; }

        func need(pos ready: bool) requires(ready) {}
        func anything() {}
        func unchanging(pos state: &mut State) writes() {}
        func one(pos state: &mut State, pos other: &mut State) writes(other) {}
        func outside(pos state: &mut State) writes(external) {}

        func keeps(pos state: &mut State, pos other: &mut State)
            requires(state.ready, other.ready)
        {
            unchanging(state);
            outside(state);
            one(state, other);
            need(state.ready);
            need(other.ready);
        }

        func part(pos both: &mut Both)
            requires(both.first.ready, both.second.ready)
        {
            one(&mut both.first, &mut both.second);
            need(both.first.ready);
            need(both.second.ready);
        }
    "#;

    assert_eq!(unproven_calls(source, &[]), ["need(other.ready)", "need(both.second.ready)"]);
}

#[test]
fn a_pure_body_may_call_confined_code_that_writes_its_own_values() {
    assert_broken(
        r#"
            struct Ends { mut low: i64; mut high: i64; }

            func swap(pos ends: &mut Ends) writes(ends) executes(confined, total)
            {
                let low = ends.low;

                ends.low = ends.high;
                ends.high = low;
            }

            func reversed(pos ends: &Ends) -> i64 executes(pure, total)
            {
                let mut copy = Ends { low = ends.low, high = ends.high };

                swap(&mut copy);

                return copy.low;
            }

            func given(pos ends: &mut Ends) executes(pure) { swap(ends); }

            func loose(pos ends: &mut Ends) writes(ends) {}
            func not_confined() executes(pure)
            {
                let mut ends = Ends { low = 1, high = 2 };

                loose(&mut ends);
            }
        "#,
        &[("pure", "swap(ends)"), ("pure", "loose(&mut ends)")],
    );
}

#[test]
fn a_const_declaration_states_a_smaller_write_set() {
    assert_exceeded(
        r#"
            const func one(pos cell: &mut Cell, pos other: &mut Cell) writes(cell) { cell.value = 1; other.value = 1; }
        "#,
        &["other.value = 1"],
    );

    assert_eq!(
        errors("const func outside(pos cell: &mut Cell) writes(cell, external) {}"),
        [(DiagnosticKind::CheckingConstantWritesOutside, "external".to_owned())]
    );

    let source = format!(
        "{DECLARATIONS}const func one(pos cell: &mut Cell, pos other: &mut Cell) writes(cell) {{ other.value = 1; }}
        const func outside(pos cell: &mut Cell) writes(cell, external) {{}}"
    );

    let application = compilation(&source);

    bray_testing::assert_goal_state_diagnostic_kind(
        application.check_diagnostics(),
        DiagnosticKind::CheckingWriteSetExceeded,
    );

    bray_testing::assert_goal_state_diagnostic_kind(
        application.check_diagnostics(),
        DiagnosticKind::CheckingConstantWritesOutside,
    );
}

#[test]
fn a_fulfillment_keeps_the_write_set_of_its_trait() {
    assert_exceeded(
        r#"
            trait Change { mut func change(pos other: &mut Cell) writes(self); }

            impl CellChange = Cell(Change) { mut func change(pos other: &mut Cell) { self.value = 1; } }
            impl PairChange = Pair(Change) { mut func change(pos other: &mut Cell) { other.value = 1; } }
            impl QuietChange = Quiet(Change) { mut func change(pos other: &mut Cell) writes(other) { other.value = 2; } }

            func generic<T>(pos value: &mut T, pos other: &mut Cell) with(T: Change) writes(value) { value.change(other); }
            func narrower<T>(pos value: &mut T, pos other: &mut Cell) with(T: Change) writes(other) { value.change(other); }
        "#,
        &["other.value = 1", "other.value = 2", "value.change(other)"],
    );
}

#[test]
fn an_atomic_operation_changes_its_storage() {
    assert_exceeded(
        r#"
            func named(pos count: &core.atomic.Atomic<usize>) writes(count) { core.atomic.fetch_add<usize, 0>(count, 1); }
            func reads(pos count: &core.atomic.Atomic<usize>) -> usize writes() { return core.atomic.load<usize, 0>(count); }
            func unnamed(pos count: &core.atomic.Atomic<usize>) writes() { core.atomic.store<usize, 0>(count, 3); }
            struct Counter { hits: core.atomic.Atomic<usize>; }

            func field(pos counter: &mut Counter) writes() { core.atomic.store<usize, 0>(&counter.hits, 5); }
            func shared() writes() { core.atomic.store<usize, 0>(&COUNT, 4); }
        "#,
        &[
            "core.atomic.store<usize, 0>(count, 3)",
            "core.atomic.store<usize, 0>(&counter.hits, 5)",
            "core.atomic.store<usize, 0>(&COUNT, 4)",
        ],
    );
}

#[test]
fn the_end_of_a_value_is_part_of_the_write_set() {
    assert_exceeded(
        r#"
            func quiet(pos value: Quiet) writes() {}
            func quiet_box(pos value: box Quiet) writes() {}
            func loud(pos value: Loud) writes() {}
            func loud_box(pos value: box Loud) writes() {}
            func replaces(pos holder: &mut Holder) writes(holder) { holder.loud = Loud { id = 1 }; }
        "#,
        &["{}", "{}", "holder.loud = Loud { id = 1 }"],
    );
}

#[test]
fn a_write_through_a_raw_pointer_counts_for_where_the_pointer_came_from() {
    let function = |name: &str, inputs: &str, clause: &str, pointer: &str, value: u32| {
        format!(
            r#"
                trusted func {name}({inputs}) {clause} uses(raw_memory, unchecked_init)
                {{
                    let pointer = {pointer};

                    writable(pointer);
                    trusted core.memory.write<u32>(pointer, {value});
                }}
            "#
        )
    };

    let mut source = r#"
        using core.memory;
        using core.target;

        struct Slot { mut address: DataPointer<u32>; mut value: u32; }

        trusted func writable(pos pointer: DataPointer<u32>) executes(pure, total)
            ensures(
                trusted core.memory.valid_write<u32>(pointer = pointer, count = 1),
                trusted core.memory.aligned_for<u32>(pointer = pointer),
            )
        {
        }

        func given() -> DataPointer<u32> writes(external) { return core.memory.null<u32>(); }
    "#
    .to_owned();

    for (value, (name, inputs, clause, pointer)) in (0..).zip([
        ("named", "pos input: DataPointer<u32>", "writes(input)", "input"),
        ("unnamed", "pos input: DataPointer<u32>", "writes()", "input"),
        ("field", "pos slot: &Slot", "writes(slot)", "slot.address"),
        (
            "other_field",
            "pos slot: &Slot, pos other: &mut Slot",
            "writes(other)",
            "slot.address",
        ),
        (
            "borrowed",
            "pos slot: &mut Slot",
            "writes(slot)",
            "core.memory.address_of_mut(&mut slot.value)",
        ),
        (
            "unnamed_borrow",
            "pos slot: &mut Slot",
            "writes()",
            "core.memory.address_of_mut(&mut slot.value)",
        ),
        ("from_outside", "", "writes(external)", "given()"),
    ]) {
        source.push_str(&function(name, inputs, clause, pointer, value));
    }

    // A `const` function changes what a raw pointer leads to as well.
    source.push_str(
        r#"
            trusted const func change(pos pointer: DataPointer<u32>) {}
            func passes_named(pos input: DataPointer<u32>) writes(input) { change(input); }
            func passes_unnamed(pos input: DataPointer<u32>) writes() { change(input); }

            struct Wrapped { address: DataPointer<u32>; }
            trusted const func change_inside(pos wrapped: Wrapped) {}
            func wraps_named(pos input: DataPointer<u32>) writes(input) { change_inside({ address = input }); }
            func wraps_unnamed(pos input: DataPointer<u32>) writes() { change_inside({ address = input }); }

            trusted const func change_behind(pos slot: &mut Slot) {}

            func lends_unnamed(pos input: DataPointer<u32>) writes()
            {
                let mut slot: Slot = { address = input, value = 0 };

                change_behind(&mut slot);
            }

            func lends_named(pos input: DataPointer<u32>, pos other: &Slot) writes(input)
            {
                let mut slot: Slot = { address = input, value = other.value };

                change_behind(&mut slot);
            }

            // Behind a shared borrow, a `const` function changes nothing.
            const func inspects(pos slot: &Slot) {}
            func shares(pos input: DataPointer<u32>) writes()
            {
                let slot: Slot = { address = input, value = 0 };

                inspects(&slot);
            }

            func iterates(pos inputs: &[DataPointer<u32>]) writes()
            {
                for input in inputs.*
                {
                    let kept = input.*;
                }
            }

            trusted const func change_stored(pos pointer: DataPointer<DataPointer<u32>>) {}

            func stores(pos input: DataPointer<u32>) writes()
            {
                let mut stored = input;
                let pointer = core.memory.address_of_mut(&mut stored);

                change_stored(pointer);
            }

            trusted func block(pos memory: DataPointer<u8>) -> DataPointer<DataPointer<u32>>
                writes() executes(pure, total) uses(layout_reinterpret)
                ensures(
                    trusted core.memory.valid_write<DataPointer<u32>>(pointer = result, count = 1),
                    trusted core.memory.aligned_for<DataPointer<u32>>(pointer = result),
                )
            {
                return trusted core.memory.reinterpret<DataPointer<u32>, u8>(memory);
            }

            trusted func allocates(pos input: DataPointer<u32>) writes() uses(manual_alloc, raw_memory, unchecked_init)
            {
                let memory = block(trusted core.memory.allocate(bytes = 8, align = 8));

                trusted core.memory.write<DataPointer<u32>>(memory, input);
                change_stored(memory);
            }
        "#,
    );

    assert_exceeded(
        &source,
        &[
            "core.memory.write<u32>(pointer, 1)",
            "core.memory.write<u32>(pointer, 3)",
            "core.memory.write<u32>(pointer, 5)",
            "change(input)",
            "change_inside({ address = input })",
            "change_behind(&mut slot)",
            "change_stored(pointer)",
            "change_stored(memory)",
        ],
    );
}

#[test]
fn a_borrow_that_raw_memory_took_in_counts_for_a_later_change() {
    let address = "core.memory.address_of_mut(&mut slot.leaf)";

    let write =
        format!("let place = {address}; ready(place); trusted core.memory.write<&mut Leaf>(place, other.leaf);");

    let wrapped = format!("put<&mut Leaf>({address}, other.leaf);");
    let lent = format!("lend({address}, other.leaf);");

    let unknown = format!(
        "let mut place = {address}; place = place; ready(place); \
         trusted core.memory.write<&mut Leaf>(place, other.leaf);"
    );

    let copy = format!(
        "let from = core.memory.address_of(&other.leaf); let to = {address}; apart(from, to); \
         trusted core.memory.copy<&mut Leaf>(source = from, destination = to, count = 1);"
    );

    let wrapped_copy = format!("take<&mut Leaf>(core.memory.address_of(&other.leaf), {address});");

    let function = |clause: &str, stores: &str, change: &str| {
        let uses = if stores.contains("trusted core.memory") {
            "uses(raw_memory, unchecked_init)"
        } else {
            ""
        };

        format!(
            r#"
                using core.memory;

                struct Leaf {{ mut count: usize; }}
                struct Slot {{ mut leaf: &mut Leaf; mut number: usize; }}

                func set(pos leaf: &mut Leaf) writes(leaf) {{ leaf.count = 1; }}

                trusted func ready<T>(pos place: DataPointer<T>) executes(pure, total)
                    ensures(
                        trusted core.memory.valid_write<T>(pointer = place, count = 1),
                        trusted core.memory.aligned_for<T>(pointer = place),
                    )
                {{
                }}

                trusted func apart<T>(pos from: DataPointer<T>, pos to: DataPointer<T>) executes(pure, total)
                    ensures(
                        trusted core.memory.valid_read<T>(pointer = from, count = 1),
                        trusted core.memory.aligned_for<T>(pointer = from),
                        trusted core.memory.initialized_range_as<T>(pointer = from, count = 1),
                        trusted core.memory.valid_write<T>(pointer = to, count = 1),
                        trusted core.memory.aligned_for<T>(pointer = to),
                        trusted core.memory.non_overlapping<T>(
                            left = from,
                            left_count = 1,
                            right = to,
                            right_count = 1,
                        ),
                    )
                {{
                }}

                trusted func put<T>(pos place: DataPointer<T>, pos value: T)
                    writes(place)
                    uses(raw_memory, unchecked_init)
                {{
                    ready(place);
                    trusted core.memory.write<T>(place, value);
                }}

                trusted func lend(pos place: DataPointer<&mut Leaf>, pos leaf: &mut Leaf)
                    writes(place)
                    uses(raw_memory, unchecked_init)
                {{
                    ready(place);
                    trusted core.memory.write<&mut Leaf>(place, leaf);
                }}

                trusted func take<T>(pos from: DataPointer<T>, pos to: DataPointer<T>)
                    writes(to)
                    uses(raw_memory, unchecked_init)
                {{
                    apart(from, to);
                    trusted core.memory.copy<T>(source = from, destination = to, count = 1);
                }}

                trusted func stores(pos slot: &mut Slot, pos other: &mut Slot)
                    writes({clause})
                    {uses}
                {{
                    {stores}
                    {change}
                }}
            "#
        )
    };

    for stores in [&write, &wrapped, &lent, &unknown, &copy, &wrapped_copy] {
        // The write itself changes only the slot.
        assert_eq!(errors(&function("slot", stores, "")), [], "{stores}");

        for change in ["slot.leaf.count = 1;", "set(slot.leaf);"] {
            assert_exceeded(&function("slot.leaf", stores, change), &[change.trim_end_matches(';')]);
            assert_eq!(errors(&function("slot, other", stores, change)), [], "{stores} {change}");
        }
    }

    // A value without borrows leaves the borrow in the slot as it is.
    let number = "put<usize>(core.memory.address_of_mut(&mut slot.number), other.number); \
                  let place = core.memory.address_of_mut(&mut slot.number); ready(place); \
                  trusted core.memory.write<usize>(place, other.number);";

    assert_eq!(errors(&function("slot.leaf, slot.number", number, "slot.leaf.count = 1;")), []);
}

#[test]
fn a_writes_clause_names_inputs_and_their_fields_in_a_declaration() {
    let unsupported = DiagnosticKind::CheckingAccessPathClauseUnsupported;

    for (body, kind) in [
        (
            "func check(pos cell: &mut Cell) writes(missing) {}",
            DiagnosticKind::BindingUnresolvedName,
        ),
        (
            "func check(pos cell: &mut Cell) writes(self) {}",
            DiagnosticKind::BindingUnresolvedName,
        ),
        (
            "func check(pos cell: &mut Cell) writes(cell.missing) {}",
            DiagnosticKind::BindingUnresolvedName,
        ),
        ("func check(pos cell: &mut Cell) writes(external.value) {}", unsupported),
        (
            "func check(pos action: func(pos cell: &mut Cell) writes(missing)) {}",
            DiagnosticKind::BindingUnresolvedName,
        ),
    ] {
        assert!(
            errors(body).iter().any(|(found, _)| *found == kind),
            "{body}: {:?}",
            errors(body)
        );
    }
}

#[test]
fn a_body_changes_only_the_fields_that_its_clause_names() {
    assert_exceeded(
        r#"
            func direct(pos pair: &mut Pair) writes(pair.first) { pair.first.value = 1; pair.second.value = 1; }
            func deeper(pos pair: &mut Pair) writes(pair.first.value) { pair.first.value = 1; pair.first = { value = 2 }; }

            func borrowed(pos pair: &mut Pair) writes(pair.first)
            {
                let first = &mut pair.first;
                let second = &mut pair.second;

                first.value = 1;
                second.value = 1;
            }

            func called(pos pair: &mut Pair) writes(pair.first)
            {
                sets(&mut pair.first);
                first_of(pair).value = 1;
                sets(&mut pair.second);
            }

            func unlimited(pos pair: &mut Pair) writes(pair.first) { anything_in(pair); }

            func first_of(pos pair: &mut Pair) -> &mut Cell borrows(&mut pair.first) writes() { return &mut pair.first; }
            func anything_in(pos pair: &mut Pair) {}
        "#,
        &[
            "pair.second.value = 1",
            "pair.first = { value = 2 }",
            "second.value = 1",
            "sets(&mut pair.second)",
            "anything_in(pair)",
        ],
    );
}

#[test]
fn a_clause_that_names_a_borrow_in_an_input_covers_what_that_borrow_reaches() {
    assert_exceeded(
        r#"
            struct Lent { mut first: &mut Cell; mut second: &mut Cell; }

            func first(pos lent: &mut Lent) writes(lent.first) { lent.first.value = 1; sets(lent.first); }
            func second(pos lent: &mut Lent) writes(lent.first) { lent.second.value = 2; }

            func first_of_value(pos lent: Lent) writes(lent.first) { lent.first.value = 3; sets(lent.first); }
            func target_of_value(pos lent: Lent) writes(lent.first.*) { lent.first.value = 4; }
            func second_of_value(pos lent: Lent) writes(lent.first) { lent.second.value = 5; }
            func second_target(pos lent: Lent) writes(lent.first.*) { sets(lent.second); }
            func deeper(pos lent: Lent) writes(lent.first.value) { sets(lent.first); }
            func in_tuple(pos lent: (&mut Cell, &mut Cell)) writes(lent.0) { lent.0.value = 6; lent.1.value = 7; }

            func moved(pos lent: Lent) writes(lent.first)
            {
                let own = lent;

                own.first.value = 8;
            }

            func taken(pos lent: Lent) writes(lent.first)
            {
                let away = lent.second;

                away.value = 9;
            }

            func change_first(pos lent: &mut Lent) writes(lent.first.*) { lent.first.value = 10; }

            func after_a_call(pos lent: &mut Lent) writes(lent.first.*)
            {
                change_first(lent);

                lent.first.value = 11;
            }
        "#,
        &[
            "lent.second.value = 2",
            "lent.second.value = 5",
            "sets(lent.second)",
            "sets(lent.first)",
            "lent.1.value = 7",
            "away.value = 9",
        ],
    );
}

#[test]
fn a_body_passes_on_what_its_clause_names() {
    assert_exceeded(
        r#"
            struct Input
            {
                mut bytes: &mut [u8];
                mut at: usize;

                mut func advance() writes(self) { self.at += 1; }
            }

            struct Parser
            {
                mut input: Input;
                mut spare: Input;

                mut func next() writes(self.input) { self.input.advance(); }
                mut func other() writes(self.input) { self.spare.advance(); }
            }

            struct Lent { mut first: &mut Cell; mut second: &mut Cell; }
            struct Outer { mut inner: Lent; mut rest: Lent; }

            func change(pos lent: &mut Lent) writes(lent.*) { lent.first.value = 1; }
            func inner(pos outer: &mut Outer) writes(outer.inner) { change(&mut outer.inner); }
            func rest(pos outer: &mut Outer) writes(outer.inner) { change(&mut outer.rest); }

            func in_a_local(pos outer: &mut Outer) writes(outer.inner)
            {
                let named = &mut outer.inner;
                let unnamed = &mut outer.rest;

                named.first.value = 2;
                unnamed.first.value = 3;
            }

            func only_first(pos lent: &mut Lent) writes(lent.first.*) { lent.first.value = 1; }
            func change_cell(pos cell: &mut Cell) writes(cell) { cell.value = 1; }

            func parts_of_a_local(pos outer: &mut Outer) writes(outer.inner)
            {
                let named = &mut outer.inner;

                change_cell(named.first);
                only_first(named);

                let cell = &mut named.first.*;

                cell.value = 1;

                let unnamed = &mut outer.rest;

                change_cell(unnamed.first);
            }

            struct Links { mut left: &mut Lent; mut right: &mut Lent; }

            func behind_left(pos links: Links) writes(links.left.first.*) { links.left.first.value = 1; }
            func behind_right(pos links: Links) writes(links.right.first.*) { links.right.first.value = 1; }
            func behind_a_borrow(pos links: Links) writes(links.left.first.*) { behind_left(links); }
            func behind_another(pos links: Links) writes(links.left.first.*) { behind_right(links); }

            func behind_a_swapped(pos links: Links) writes(links.left.first.*)
            {
                let own: Links = { left = links.right, right = links.left };

                behind_left(own);
            }

            func behind_a_replaced(pos links: Links, pos cell: &mut Cell)
                writes(links.left.first, links.left.first.*)
            {
                links.left.first = cell;

                behind_left(links);
            }

            func reference_behind(pos links: Links) writes(links.left.first) { links.left.first.value = 1; }
            func reference_passed_on(pos links: Links) writes(links.left.first) { reference_behind(links); }

            func first(pos lent: Lent) writes(lent.first.*) { lent.first.value = 4; }
            func second(pos lent: Lent) writes(lent.second.*) { lent.second.value = 5; }
            func passed_on(pos lent: Lent) writes(lent.first.*) { first(lent); }
            func passed_to_another(pos lent: Lent) writes(lent.first.*) { second(lent); }

            func swapped(pos lent: Lent) writes(lent.first.*)
            {
                let own: Lent = { first = lent.second, second = lent.first };

                first(own);
            }
        "#,
        &[
            "self.spare.advance()",
            "change(&mut outer.rest)",
            "unnamed.first.value = 3",
            "change_cell(unnamed.first)",
            "behind_right(links)",
            "behind_left(own)",
            "behind_left(links)",
            "second(lent)",
            "first(own)",
        ],
    );
}

const LINKED: &str = r#"
    struct Node { count: &core.atomic.Atomic<usize>; link: &Node; }
    struct Leaf { mut c: usize; }
    struct Tree { mut leaf: Leaf; mut size: usize; }
    struct TreeHolder { mut link: &mut Tree; }
    struct Leaves { mut a: &mut Leaf; mut b: &mut Leaf; }
    struct Outer { mut leaves: Leaves; }
    struct Entry { mut link: &Node; }
    struct Slot { mut leaf: (&mut Leaf)?; }
    struct Row { mut leaves: [&mut Leaf; 2]; }
    struct Boxed { mut leaves: box Leaves; }

    func add(pos count: &core.atomic.Atomic<usize>) writes(count)
    {
        _ = core.atomic.fetch_add<usize, 0>(count, 1);
    }

    func add_own(pos node: &Node) writes(node.count) { add(node.count); }
    func add_linked(pos node: &Node) writes(node.link.count) { add(node.link.count); }
    func add_in_value(pos node: Node) writes(node.link.count) { add(node.link.count); }
    func add_in_entry(pos entry: &mut Entry) writes(entry.link.count) { add(entry.link.count); }
    func add_all_in_entry(pos entry: &mut Entry) writes(entry.link) { add(entry.link.count); }
    func set_link(pos entry: &mut Entry, pos other: &Node) writes(entry.link) { entry.link = other; }
    func put_first(pos leaves: &mut Leaves) writes(leaves.a.c) { leaves.a.c = 1; }
    func set_leaf(pos leaf: &mut Leaf) writes(leaf) { leaf.c = 3; }
    func set_first(pos leaves: Leaves) writes(leaves.a) { leaves.a.c = 1; }
    func set_first_behind(pos leaves: &mut Leaves) writes(leaves.a) { leaves.a.c = 1; }
    func replace_first(pos leaves: &mut Leaves, pos other: &mut Leaf) writes(leaves.a) { leaves.a = other; }
    func replace_any(pos leaves: &mut Leaves, pos other: &mut Leaf) writes(leaves) { leaves.a = other; }
    func set_all(pos leaves: &mut Leaves) writes(leaves) { leaves.a.c = 1; leaves.b.c = 1; }
    func set_held(pos place: &mut &mut Leaf) writes(place) { place.c = 1; }
    func set_some(pos leaves: &mut [&mut Leaf]) writes(leaves) { if leaves.length() > 0 { leaves[0].c = 1; } }
    func replace_boxed(pos boxed: &mut Boxed, pos other: &mut Leaf) writes(boxed.leaves) { boxed.leaves.a = other; }
    func set_boxed(pos boxed: &mut Boxed) writes(boxed.leaves.a.*) { boxed.leaves.a.c = 1; }

    async func wait_linked(pos node: &Node) writes(node.link.count, static, external) { add(node.link.count); }
    async func wait_value(pos node: Node) writes(node.link.count, static, external) { add(node.link.count); }

    async func wait_leaf(pos node: Node, pos leaf: &mut Leaf) writes(node.link.count, leaf.c, static, external)
    {
        add(node.link.count);
        leaf.c = 1;
    }

    async func wait_count(pos count: &core.atomic.Atomic<usize>) writes(count, static, external) { add(count); }
    async func wait_set(pos leaf: &mut Leaf) writes(leaf, static, external) { leaf.c = 1; }
    async func wait_entry(pos entry: &mut Entry) writes(entry.link, static, external) { add(entry.link.count); }
"#;

fn linked(body: &str) -> String {
    format!("{LINKED}{body}")
}

#[test]
fn a_body_reaches_a_named_part_through_a_copied_or_borrowed_way() {
    let bodies = [
        "func f(pos node: &Node) writes(node.link.count) { add_linked(node); add_linked(node); }",
        "func f(pos node: &Node) writes(node.link.count) { let next = node.link; add(next.count); }",
        "func f(pos node: &Node) writes(node.link.count) { let copied = node; add(copied.link.count); }",
        "func f(pos node: &Node) writes(node.link.count)
        {
            let next = node.link;

            _ = core.atomic.fetch_add<usize, 0>(next.count, 1);
        }",
        "func f(mut pos node: &Node) writes(node.count) { add(node.count); node = node.link; }",
        "func f(mut pos tree: &mut Tree, other: &mut Tree) writes(tree.size) { tree.size = 1; tree = other; }",
        "func f(pos holder: &mut TreeHolder) writes(holder.link.leaf.c) { let leaf = &mut holder.link.leaf; leaf.c = 1; }",
        "func f(pos outer: &mut Outer) writes(outer.leaves.a.c) { let leaves = &mut outer.leaves; put_first(leaves); }",
        "func f(pos node: Node) writes(node.link.count) { add_in_value(node); }",
        "func f(pos leaves: Leaves, pos entry: &mut Entry, pos other: &Node) writes(leaves.a, entry.link)
        {
            entry.link = other;
            set_first(leaves);
        }",
        "func f(pos entry: &mut Entry) writes(entry.link.count) { add_in_entry(entry); add_in_entry(entry); }",
        "func f(pos leaves: &mut Leaves) writes(leaves.a)
        {
            set_first_behind(leaves);
            set_first_behind(leaves);
            set_leaf(leaves.a);
        }",
        "func f(pos leaves: &mut Leaves, pos other: &mut Leaf) writes(leaves.a) { let a = &mut leaves.a; a.* = other; }",
        "func f(pos leaves: &mut Leaves) writes(leaves.a.*) { let a = &mut leaves.a; a.c = 1; }",
        "func f(pos leaf: &mut Leaf) writes(leaf) { let mut copy = leaf; set_held(&mut copy); }",
        "func f(mut pos leaves: Leaves) writes(leaves.a) { set_held(&mut leaves.a); }",
        "func f(pos leaves: &mut Leaves, pos other: &mut Leaf) writes(leaves.a, other)
        {
            leaves.a = other;
            set_held(&mut leaves.a);
        }",
        "func f(pos leaves: &mut Leaves, pos other: &mut Leaf) writes(leaves)
        {
            replace_first(leaves, other);
            set_leaf(leaves.b);
        }",
        "func f(pos slot: &mut Slot) writes(slot.leaf) { if let ?leaf = slot.leaf { set_leaf(leaf); } }",
        "func f(pos leaves: &mut Leaves, pos other: &mut Leaf, replaces: bool) writes(leaves)
        {
            if replaces { replace_first(leaves, other); }
            set_leaf(leaves.b);
        }",
        "func f(pos boxed: &mut Boxed) writes(boxed.leaves.a.*) { set_boxed(boxed); set_boxed(boxed); }",
        "func f(pos boxed: &mut Boxed, pos other: &mut Leaf) writes(boxed.leaves, other)
        {
            replace_boxed(boxed, other);
            set_boxed(boxed);
        }",
    ];

    for body in bodies {
        assert_eq!(errors(&linked(body)), [], "{body}");
    }
}

#[test]
fn a_way_that_leads_elsewhere_reaches_no_named_part() {
    let bodies = [
        (
            "func f(pos node: &Node) writes(node.link.count) { let next = node.link; add(next.link.count); }",
            "add(next.link.count)",
        ),
        (
            "func f(pos node: &Node) writes(node.link.count) { add_own(node); }",
            "add_own(node)",
        ),
        (
            "func f(pos node: &Node) writes(node.link.count) { add_linked(node.link); }",
            "add_linked(node.link)",
        ),
        (
            "func f(mut pos node: &Node) writes(node.count) { node = node.link; add(node.count); }",
            "add(node.count)",
        ),
        (
            "func f(mut pos node: &Node) writes(node.count)
            {
                let mut left: u32 = 3;

                while left > 0
                {
                    add(node.count);

                    node = node.link;
                    left -= 1;
                }
            }",
            "add(node.count)",
        ),
        (
            "func f(pos node: &Node, other: &Node, picks: bool) writes(node.link.count)
            {
                let mut next = node.link;

                if picks { next = other; }

                add(next.count);
            }",
            "add(next.count)",
        ),
        (
            "func f(pos node: Node, other: &Node) writes(node.link.count)
            {
                add_in_value(Node { count = node.count, link = other });
            }",
            "add_in_value(Node { count = node.count, link = other })",
        ),
        (
            "func f(pos entry: &mut Entry, other: &Node) writes(entry.link)
            {
                set_link(entry, other);
                add_in_entry(entry);
            }",
            "add_in_entry(entry)",
        ),
        (
            "func f(pos entry: &mut Entry, other: &Node) writes(entry.link)
            {
                let link = &mut entry.link;

                link.* = other;
                add_in_entry(entry);
            }",
            "add_in_entry(entry)",
        ),
        (
            "func f(pos outer: &mut Outer) writes(outer.leaves.a.c) { let leaves = &mut outer.leaves; leaves.b.c = 1; }",
            "leaves.b.c = 1",
        ),
        (
            "func f(pos tree: &mut Tree) writes(tree.leaf.c) { let leaf = &mut tree.leaf; set_leaf(leaf); }",
            "set_leaf(leaf)",
        ),
        (
            "func f(pos entry: &mut Entry, other: &Node) writes(entry.link)
            {
                entry.link = other;
                add_in_entry(entry);
            }",
            "add_in_entry(entry)",
        ),
        (
            "func f(pos entry: &mut Entry, other: &Node) writes(entry.link)
            {
                entry.link = other;
                add_all_in_entry(entry);
            }",
            "add_all_in_entry(entry)",
        ),
        (
            "func f(pos slot: &mut Slot, pos other: &mut Leaf) writes(slot.leaf)
            {
                slot.leaf = other;

                if let ?leaf = slot.leaf { set_leaf(leaf); }
            }",
            "set_leaf(leaf)",
        ),
        (
            "func f(pos row: &mut Row, pos other: &mut Leaf, at: usize) writes(row.leaves) requires(at < 2)
            {
                row.leaves[0] = other;
                row.leaves[at].c = 1;
            }",
            "row.leaves[at].c = 1",
        ),
        (
            "func f(pos leaves: &mut Leaves, pos other: &mut Leaf) writes(leaves.a.*) { leaves.a = other; }",
            "leaves.a = other",
        ),
        (
            "func f(pos leaf: &mut Leaf) writes() { let mut copy = leaf; set_held(&mut copy); }",
            "set_held(&mut copy)",
        ),
        (
            "func f(mut pos leaves: Leaves) writes() { set_held(&mut leaves.a); }",
            "set_held(&mut leaves.a)",
        ),
        (
            "func f(pos leaves: &mut Leaves, pos other: &mut Leaf) writes(leaves.a)
            {
                leaves.a = other;
                set_held(&mut leaves.a);
            }",
            "set_held(&mut leaves.a)",
        ),
        (
            "func f(mut pos leaves: Leaves, pos other: &mut Leaf, sets: bool) writes(leaves)
            {
                if sets { replace_first(&mut leaves, other); }

                set_first_behind(&mut leaves);
            }",
            "set_first_behind(&mut leaves)",
        ),
        (
            "func f(pos leaves: &mut Leaves, pos other: &mut Leaf) writes(leaves)
            {
                replace_any(leaves, other);
                set_all(leaves);
            }",
            "set_all(leaves)",
        ),
        (
            "func f(pos leaves: &mut Leaves, pos other: &mut Leaf) writes(leaves.a.*)
            {
                let a = &mut leaves.a;

                a.* = other;
            }",
            "a.* = other",
        ),
        (
            "func f(pos entry: &mut Entry, pos other: &Node) writes(entry.link.*)
            {
                let link = &mut entry.link;

                link.* = other;
            }",
            "link.* = other",
        ),
        (
            "func f(pos leaves: &mut Leaves, pos other: &mut Leaf) writes(leaves.a)
            {
                replace_first(leaves, other);
                set_leaf(leaves.a);
            }",
            "set_leaf(leaves.a)",
        ),
        (
            "func f(pos leaves: &mut Leaves, pos other: &mut Leaf) writes(leaves.a)
            {
                replace_first(leaves, other);
                leaves.a.c = 1;
            }",
            "leaves.a.c = 1",
        ),
        (
            "func f(pos leaves: &mut Leaves, pos other: &mut Leaf, replaces: bool) writes(leaves)
            {
                if replaces { replace_first(leaves, other); }
                set_leaf(leaves.a);
            }",
            "set_leaf(leaves.a)",
        ),
        (
            "func f(pos leaves: &mut [&mut Leaf; 2], pos other: &mut Leaf) writes(leaves)
            {
                leaves[0] = other;
                set_some(&mut leaves[0..2]);
            }",
            "set_some(&mut leaves[0..2])",
        ),
        (
            "func f(pos all: &mut [Leaves; 2], pos other: &mut Leaf, index: usize) requires(index < 2) writes(all)
            {
                all[0].a = other;
                set_all(&mut all[index]);
            }",
            "set_all(&mut all[index])",
        ),
        (
            "func f(pos boxed: &mut Boxed, pos other: &mut Leaf) writes(boxed.leaves)
            {
                replace_boxed(boxed, other);
                boxed.leaves.a.c = 1;
            }",
            "boxed.leaves.a.c = 1",
        ),
        (
            "func f(pos boxed: &mut Boxed, pos other: &mut Leaf) writes(boxed.leaves)
            {
                replace_boxed(boxed, other);
                set_boxed(boxed);
            }",
            "set_boxed(boxed)",
        ),
    ];

    for (body, exceeding) in bodies {
        assert_exceeded(&linked(body), &[exceeding]);
    }
}

#[test]
fn a_body_awaits_code_that_changes_only_what_its_clause_names() {
    let accepted = [
        "async func f(pos node: &Node) writes(node.link.count, static, external) { await wait_linked(node); }",
        "async func f(pos node: Node) writes(node.link.count, static, external) { await wait_value(node); }",
        "async func f(pos node: Node) writes(node.link.count, static, external)
        {
            let mut leaf = Leaf { c = 0 };

            await wait_leaf(node, &mut leaf);
        }",
        "async func f(pos leaves: &mut Leaves) writes(leaves.a, static, external) { await wait_set(leaves.a); }",
        "async func f(pos node: &Node) writes(node.count, static, external) { await wait_count(node.count); }",
    ];

    for body in accepted {
        assert_eq!(errors(&linked(body)), [], "{body}");
    }

    let exceeding = [
        (
            "async func f(pos node: &Node) writes(node.link.count, static, external) { await wait_linked(node.link); }",
            "await wait_linked(node.link)",
        ),
        (
            "async func f(pos node: Node, other: &Node) writes(node.link.count, static, external)
            {
                await wait_value(Node { count = node.count, link = other });
            }",
            "await wait_value(Node { count = node.count, link = other })",
        ),
        (
            "async func f(pos node: Node, pos leaf: &mut Leaf) writes(node.link.count, static, external)
            {
                await wait_leaf(node, leaf);
            }",
            "await wait_leaf(node, leaf)",
        ),
        (
            "async func f(pos entry: &mut Entry, other: &Node) writes(entry.link, static, external)
            {
                entry.link = other;

                await wait_entry(entry);
            }",
            "await wait_entry(entry)",
        ),
        (
            "async func f(pos leaves: &mut Leaves) writes(leaves.a, static, external) { await wait_set(leaves.b); }",
            "await wait_set(leaves.b)",
        ),
    ];

    for (body, exceeding) in exceeding {
        assert_exceeded(&linked(body), &[exceeding]);
    }
}

#[test]
fn a_named_part_leaves_out_what_a_shared_borrow_from_another_part_leads_to() {
    assert_exceeded(
        r#"
            struct Meter { mut count: &core.atomic.Atomic<usize>; mut name: &string; }
            struct Meters { mut first: Meter; mut second: Meter; }

            func reset(pos meter: &mut Meter) writes(meter.*)
            {
                core.atomic.store<usize, 4>(meter.count, 0);
            }

            func resets_first(pos meters: &mut Meters) writes(meters.first) { reset(&mut meters.first); }

            func renamed(pos meters: &mut Meters) writes(meters.first)
            {
                meters.first.name = meters.second.name;

                reset(&mut meters.first);
            }

            func resets_second(pos meters: &mut Meters) writes(meters.first)
            {
                meters.first.count = meters.second.count;

                reset(&mut meters.first);
            }

            func through_a_local(pos meters: &mut Meters) writes(meters.first)
            {
                let other = &meters.second;

                meters.first.count = other.count;

                reset(&mut meters.first);
            }

            func through_the_whole(pos meters: &mut Meters) writes(meters.first)
            {
                let whole = &meters.*;

                meters.first.count = whole.second.count;

                reset(&mut meters.first);
            }

            const func count(pos meter: &Meter) -> &core.atomic.Atomic<usize> borrows(meter.count)
            {
                return meter.count;
            }

            func through_a_result(pos meters: &mut Meters) writes(meters.first)
            {
                meters.first.count = count(&meters.second);

                reset(&mut meters.first);
            }

            func take_second(pos meters: &mut Meters) writes(meters.first.count)
            {
                meters.first.count = meters.second.count;
            }

            func through_a_call(pos meters: &mut Meters) writes(meters.first)
            {
                take_second(meters);

                reset(&mut meters.first);
            }

            func renamed_from_a_local(pos meters: &mut Meters) writes(meters.first)
            {
                let other = &meters.second;

                meters.first.name = other.name;

                reset(&mut meters.first);
            }

            struct Counts { hits: &core.atomic.Atomic<usize>; misses: &core.atomic.Atomic<usize>; }

            struct Cache
            {
                counts: Counts;
                mut size: usize;

                func hit() writes(self.counts) { add(self.counts.hits); }
                func grow() writes(self.size) { add(self.counts.hits); }
            }

            func add(pos count: &core.atomic.Atomic<usize>) writes(count)
            {
                _ = core.atomic.fetch_add<usize, 0>(count, 1);
            }

            func hit(pos counts: &Counts) writes(counts.hits) { add(counts.hits); }
            func hit_directly(pos counts: &mut Counts) writes(counts.hits)
            {
                _ = core.atomic.fetch_add<usize, 0>(counts.hits, 1);
            }

            func hit_through_a_local(pos counts: &Counts) writes(counts.hits)
            {
                let hits = counts.hits;

                add(hits);
            }

            func missed(pos counts: &Counts) writes(counts.hits) { add(counts.misses); }

            struct Node { count: &core.atomic.Atomic<usize>; link: &Node; }

            func next(pos node: &Node) writes(node.link.count) { add(node.link.count); }

            func behind_a_link(pos node: &Node) writes(node.count)
            {
                let own = &node.link.*;

                add(own.count);
            }

            func behind_a_link_and_a_part(pos meters: &mut Meters, pos node: &Node) writes(meters.first, node.count)
            {
                let own = &node.link.*;

                meters.first.count = own.count;

                reset(&mut meters.first);
            }

            func after_next(pos node: &Node) writes(node.link.count)
            {
                let following = node.link;

                add(following.link.count);
            }

            func every(pos node: &Node) writes(node.link.count)
            {
                let mut current = node;
                let mut left: u32 = 3;

                while left > 0
                {
                    add(current.link.count);

                    current = current.link;
                    left -= 1;
                }
            }

            func after_another(mut pos node: &Node) writes(node.link.count)
            {
                node = node.link;

                add(node.link.count);
            }

            func every_other(mut pos node: &Node) writes(node.link.count)
            {
                let mut left: u32 = 3;

                while left > 0
                {
                    add(node.link.count);

                    node = node.link;
                    left -= 1;
                }
            }

            func through_another(pos meters: &mut Meters, mut pos node: &Node) writes(meters.first, node.link.count)
            {
                node = node.link;
                meters.first.count = node.link.count;

                reset(&mut meters.first);
            }

            struct Own { count: core.atomic.Atomic<usize>; link: &Own; }

            func own_count(pos node: &Own) writes(node.link.count) { add(&node.link.count); }

            func own_count_after(mut pos node: &Own) writes(node.link.count)
            {
                node = node.link;

                add(&node.link.count);
            }

            struct Log { mut at: usize; count: &core.atomic.Atomic<usize>; }

            func step(pos log: &mut Log) writes(log.at) { log.at += 1; }

            func steps(pos log: &mut Log) writes(log.at)
            {
                step(log);
                step(log);
            }
        "#,
        &[
            "reset(&mut meters.first)",
            "reset(&mut meters.first)",
            "reset(&mut meters.first)",
            "reset(&mut meters.first)",
            "reset(&mut meters.first)",
            "add(self.counts.hits)",
            "add(counts.misses)",
            "add(own.count)",
            "reset(&mut meters.first)",
            "add(following.link.count)",
            "add(current.link.count)",
            "add(node.link.count)",
            "add(node.link.count)",
            "reset(&mut meters.first)",
            "add(&node.link.count)",
        ],
    );
}

#[test]
fn a_clause_that_names_a_borrow_says_nothing_about_another_one_in_its_place() {
    assert_exceeded(
        r#"
            struct Lent { mut first: &mut Cell; mut second: &mut Cell; }

            func behind(pos lent: &mut Lent, pos other: &mut Cell) writes(lent.first, lent.first.*)
            {
                lent.first.value = 1;
                lent.first = other;
                lent.first.value = 2;
            }

            func in_value(pos lent: Lent, pos other: &mut Cell) writes(lent.first)
            {
                let mut own = lent;

                own.first = other;
                own.first.value = 3;
            }

            func swapped(pos lent: Lent) writes(lent.first)
            {
                let mut own = lent;

                own.first = own.second;
                own.first.value = 4;
            }

            struct Slot { mut cell: &mut Cell; }
            struct Slots { mut first: &mut Slot; mut second: &mut Cell; }

            func linked(pos slots: Slots) writes(slots.first)
            {
                slots.first.cell = slots.second;
                slots.first.cell.value = 5;
            }

            func change(pos slot: &mut Slot) writes(slot) { slot.cell.value = 6; }

            func linked_for_a_call(pos slots: Slots) writes(slots.first)
            {
                change(slots.first);

                slots.first.cell = slots.second;

                change(slots.first);
            }
        "#,
        &[
            "lent.first.value = 2",
            "own.first.value = 3",
            "own.first.value = 4",
            "slots.first.cell.value = 5",
            "change(slots.first)",
        ],
    );
}

#[test]
fn a_call_that_changes_a_field_leaves_what_the_borrows_of_the_input_reach() {
    assert_exceeded(
        r#"
            struct Reader { text: &[u8]; mut offset: usize; mut line: usize; }
            struct Meter { count: &core.atomic.Atomic<usize>; mut offset: usize; }
            struct Cursor { target: &mut Cell; mut offset: usize; }

            func step(pos reader: &mut Reader) writes(reader.offset) { reader.offset += 1; }
            func steps(pos reader: &mut Reader) writes(reader.offset) { step(reader); step(reader); }
            func other_field(pos reader: &mut Reader) writes(reader.line) { step(reader); }

            func advance_meter(pos meter: &mut Meter) writes(meter.offset) { meter.offset += 1; }
            func change_meter(pos meter: &mut Meter) writes(meter) {}
            func count(pos meter: &Meter) writes(meter) {}

            func meter_field(pos meter: &mut Meter) writes(meter.offset) { advance_meter(meter); }
            func whole_meter(pos meter: &mut Meter) writes(meter.offset) { change_meter(meter); }
            func shared_meter(pos meter: &Meter) writes(meter.offset) { count(meter); }

            func advance_cursor(pos cursor: &mut Cursor) writes(cursor.offset) { cursor.offset += 1; }
            func change_target(pos cursor: &mut Cursor) writes(cursor.target.value) { cursor.target.value = 1; }

            func cursor_field(pos cursor: &mut Cursor) writes(cursor.offset) { advance_cursor(cursor); }
            func cursor_target(pos cursor: &mut Cursor) writes(cursor.offset) { change_target(cursor); }
        "#,
        &[
            "step(reader)",
            "change_meter(meter)",
            "count(meter)",
            "change_target(cursor)",
        ],
    );
}

#[test]
fn a_call_that_changes_a_field_leaves_the_rest_of_the_input_as_it_is() {
    assert_eq!(
        unproven_calls(
            &format!(
                r#"{DECLARATIONS}
                func high(pos value: i64) requires(value > 5) {{}}
                func first(pos pair: &mut Pair) writes(pair.first) {{ pair.first.value = 1; }}
                func whole(pos pair: &mut Pair) writes(pair) {{}}

                func caller(pos pair: &mut Pair) requires(pair.first.value > 5, pair.second.value > 5)
                {{
                    first(pair);
                    high(pair.second.value);
                    high(pair.first.value);
                    whole(pair);
                    high(pair.second.value);
                }}
            "#
            ),
            &[]
        ),
        ["high(pair.first.value)", "high(pair.second.value)"],
    );
}

#[test]
fn a_call_that_changes_what_a_stored_borrow_reaches_keeps_the_borrow() {
    assert_eq!(
        unproven_calls(
            &format!(
                r#"{DECLARATIONS}
                func one(pos value: i64) requires(value == 1) {{}}

                func fill(pos link: &mut Link) writes(link.target.value) ensures(link.target.value == 1)
                {{
                    link.target.value = 1;
                }}

                func replace(pos link: &mut Link) ensures(link.target.value == 1) {{ link.target.value = 1; }}

                func filled()
                {{
                    let mut cell: Cell = {{ value = 0 }};
                    let mut other: Cell = {{ value = 0 }};

                    {{
                        let mut link: Link = {{ target = &mut cell }};
                        fill(&mut link);
                    }}

                    one(cell.value);
                    one(other.value);
                }}

                func replaced()
                {{
                    let mut cell: Cell = {{ value = 0 }};

                    {{
                        let mut link: Link = {{ target = &mut cell }};
                        replace(&mut link);
                    }}

                    one(cell.value);
                }}
            "#
            ),
            &[]
        ),
        ["one(other.value)", "one(cell.value)"],
    );
}

#[test]
fn code_that_gets_a_returned_raw_pointer_changes_only_what_the_pointer_borrows() {
    for (clause, valid) in [
        ("borrows(buffer.pointer[buffer.count..buffer.capacity])", true),
        ("borrows(buffer.pointer)", true),
        ("borrows(buffer)", false),
        ("", false),
    ] {
        let application = compilation(&format!(
            r#"
                trusted module app;

                using core.memory;

                struct Buffer
                    requires(self.count <= self.capacity)
                {{
                    pointer: DataPointer<u8>;
                    mut capacity: usize;
                    mut count: usize;
                }}

                @link(name = "native")
                @symbol(name = "spare")
                extern trusted func spare(pos buffer: &mut Buffer) -> DataPointer<u8>
                    {clause}
                    writes()
                    uses(raw_memory);

                @link(name = "native")
                @symbol(name = "fill")
                extern trusted func fill(pos destination: DataPointer<u8>) uses(raw_memory);

                trusted func run(pos buffer: &mut Buffer)
                    requires(buffer.capacity == 8)
                    ensures(buffer.capacity == 8)
                    uses(raw_memory)
                {{
                    let destination = trusted spare(buffer);
                    trusted fill(destination);
                }}
            "#
        ));

        let diagnostics = application.check_diagnostics();

        if valid {
            assert!(!diagnostics.has_errors(), "{clause}: {diagnostics:#?}");
        } else {
            assert_goal_state_diagnostic_kind(diagnostics, DiagnosticKind::CheckingPostconditionNotProven);
        }
    }
}

const STATICS: &str = r#"
    struct Stats { hits: core.atomic.Atomic<usize>; misses: core.atomic.Atomic<usize>; }

    static OTHER: core.atomic.Atomic<usize> = core.atomic.initialize<usize>(0);
    static STATS: Stats = { hits = core.atomic.initialize<usize>(0), misses = core.atomic.initialize<usize>(0) };
    static LENT: &core.atomic.Atomic<usize> = &COUNT;

    func bump(pos cell: &core.atomic.Atomic<usize>) writes(cell) { core.atomic.store<usize, 0>(cell, 1); }
    func one() writes(COUNT) { bump(&COUNT); }
"#;

#[test]
fn a_body_changes_only_the_parts_of_statics_that_its_clause_names() {
    for (clause, call, valid) in [
        ("COUNT", "bump(&COUNT)", true),
        ("app.COUNT", "bump(&COUNT)", true),
        ("(COUNT)", "bump(&COUNT)", true),
        ("OTHER", "bump(&COUNT)", false),
        ("external", "bump(&COUNT)", false),
        ("STATS", "bump(&STATS.hits)", true),
        ("app.STATS.hits", "bump(&STATS.hits)", true),
        ("STATS.hits", "bump(&STATS.misses)", false),
        ("OTHER", "bump(LENT)", false),
        ("LENT", "bump(LENT)", true),
        ("COUNT", "one()", true),
        ("COUNT, OTHER", "one()", true),
        ("OTHER", "one()", false),
        ("external", "one()", false),
        ("COUNT", "shows(&{ value = 1 })", false),
        ("static", "bump(&COUNT)", true),
        ("static", "bump(&STATS.misses)", true),
        ("static", "one()", true),
        ("static", "shows(&{ value = 1 })", false),
        ("static", "anything(&mut { value = 1 })", false),
        ("static, external", "anything(&mut { value = 1 })", true),
        ("COUNT", "anything(&mut { value = 1 })", false),
    ] {
        let body = format!("{STATICS} func check() writes({clause}) {{ {call}; }}");

        let expected: &[&str] = if valid {
            &[]
        } else {
            &[call]
        };

        assert_exceeded(&body, expected);
    }
}

#[test]
fn a_const_function_names_no_static_in_its_write_set() {
    for entry in ["COUNT", "static"] {
        assert_eq!(
            errors(&format!("const func outside(pos cell: &mut Cell) writes(cell, {entry}) {{}}")),
            [(DiagnosticKind::CheckingConstantWritesOutside, entry.to_owned())]
        );
    }
}

#[test]
fn a_clause_with_every_static_and_external_limits_only_the_inputs() {
    let declarations = |clause: &str| {
        r#"
            trait Action { func act(pos cell: &mut Cell); }
            struct Pointed { target: DataPointer<Cell>; destruct() {} }
            struct Borrowed { target: &mut Cell; destruct() {} }

            func whole(pos meter: &mut Meter) {}
            func hand(pos pointer: DataPointer<Cell>) {}
            async func later(pos cell: &mut Cell) {}

            struct Meter
            {
                mut count: Cell;
                mut other: Cell;

                mut func direct() writes({clause}) { anything(&mut self.count); }
                mut func bound<T>(pos value: &T) writes({clause}, value) with(T: Action) { value.act(&mut self.count); }
                mut func viewed(pos value: &view Action) writes({clause}, value) { value.act(&mut self.count); }
                mut func called(pos run: func(pos cell: &mut Cell)) writes({clause}) { run(&mut self.count); }
                mut func ended(pos value: Loud) writes({clause}) { self.count.value = value.id; }
                mut func handed(pos value: DataPointer<Cell>) writes({clause}, value) { hand(value); }
                mut async func awaited() writes({clause}) { await later(&mut self.count); }

                mut func beside() writes({clause}) { anything(&mut self.other); }
                mut func all() writes({clause}) { whole(&mut self); }
                mut func unnamed(pos value: &view Action) writes({clause}) { value.act(&mut self.count); }
                mut func pointer(pos value: Pointed) writes({clause}) {}
                mut func unnamed_pointer(pos value: DataPointer<Cell>) writes({clause}) { hand(value); }
                mut func lent() writes({clause}) { let held = Borrowed { target = &mut self.other }; }
                mut async func awaited_beside() writes({clause}) { await later(&mut self.other); }
                mut async func kept() writes({clause}) { let future = later(&mut self.other); await future; }
                mut async func given(pos future: Future<unit>) writes({clause}) { await future; }
            }
        "#
        .replace("{clause}", clause)
    };

    let beyond_the_inputs = [
        "anything(&mut self.other)",
        "whole(&mut self)",
        "value.act(&mut self.count)",
        "{}",
        "hand(value)",
        "{ let held = Borrowed { target = &mut self.other }; }",
        "await later(&mut self.other)",
        "await future",
        "await future",
    ];

    assert_exceeded(&declarations("self.count, static, external"), &beyond_the_inputs);

    let everywhere = [
        "anything(&mut self.count)",
        "value.act(&mut self.count)",
        "value.act(&mut self.count)",
        "run(&mut self.count)",
        "{ self.count.value = value.id; }",
        "hand(value)",
        "await later(&mut self.count)",
    ];

    assert_exceeded(
        &declarations("self.count, external"),
        &[&everywhere[..], &beyond_the_inputs].concat(),
    );
}

#[test]
fn an_exceeded_write_set_says_when_nothing_limits_the_code_that_runs() {
    for (body, note) in [
        (
            "func check(pos cell: &mut Cell) writes(cell) { anything(cell); }",
            DiagnosticNoteKind::AllowUnlimitedCode,
        ),
        (
            "func check(pos cell: &Cell) writes(cell) { shows(cell); }",
            DiagnosticNoteKind::NameChangedStorage,
        ),
        (
            "func check(pos cell: &mut Cell) writes(static, external) { anything(cell); }",
            DiagnosticNoteKind::NameChangedStorage,
        ),
    ] {
        let compilation = compilation(&format!("{DECLARATIONS}{body}"));
        let diagnostics = compilation.check_diagnostics();

        let notes = diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.kind() == DiagnosticKind::CheckingWriteSetExceeded)
            .flat_map(|diagnostic| diagnostic.notes().iter().map(|note| note.kind()))
            .collect::<Vec<_>>();

        assert_eq!(notes, [note], "{body}");
    }
}

#[test]
fn a_write_set_with_an_unknown_or_wrong_static_name_is_rejected() {
    for (entry, kind, name) in [
        ("app.MISSING", DiagnosticKind::BindingUnresolvedName, "MISSING"),
        ("STATS.missing", DiagnosticKind::BindingUnresolvedName, "missing"),
        ("LIMIT", DiagnosticKind::BindingWrongNameKind, "LIMIT"),
        ("TABLE", DiagnosticKind::BindingGenericArgumentCountMismatch, "TABLE"),
    ] {
        let body = format!(
            r#"
            {STATICS}
            const LIMIT: usize = 3;
            static TABLE<const SIZE: usize>: core.atomic.Atomic<usize> = core.atomic.initialize<usize>(SIZE);
            func check() writes({entry}) {{}}
            "#
        );

        assert_eq!(errors(&body), [(kind, name.to_owned())], "{entry}");
    }
}

const ELEMENTS: &str = r#"
    struct Item { mut count: i64; mut size: i64; }
    struct List { mut items: [Item; 4]; mut length: usize; }
    struct Shelf { mut items: &mut [Item]; mut length: usize; }

    func count_of(pos item: &mut Item) writes(item.count) { item.count = 1; }
    func one_of(pos items: &mut [Item; 4], pos index: usize) requires(index < 4) writes(items[index].count)
    {
        items[index].count = 1;
    }
    func some_of(pos items: &mut [Item], pos start: usize, pos end: usize)
        requires(start <= end, end <= items.length())
        writes(items[start..end])
    {
        let mut index = start;

        while index < end { items[index].count = 1; index += 1; }
    }
"#;

#[test]
fn a_body_changes_only_the_elements_that_its_clause_names() {
    assert_exceeded(
        &format!(
            r#"{ELEMENTS}
                func literal(pos items: &mut [Item; 4]) writes(items[0].count)
                {{
                    items[0].count = 1;
                    items[1].count = 3;
                }}

                func field(pos items: &mut [Item; 4]) writes(items[0].count) {{ items[0].size = 2; }}

                func input(pos items: &mut [Item; 4], pos index: usize, pos other: usize)
                    requires(index < 4, other < 4)
                    writes(items[index])
                {{
                    items[index].count = 1;
                    items[index] = {{ count = 2, size = 2 }};
                    items[other].count = 3;
                }}

                func copied(pos items: &mut [Item; 4], pos index: usize) requires(index < 4) writes(items[index].count)
                {{
                    let place = index;
                    let item = &mut items[place];

                    item.count = 1;
                    item.size = 2;
                }}

                func equal(pos items: &mut [Item; 4], pos index: usize, pos other: usize)
                    requires(index < 4, other == index)
                    writes(items[index])
                {{
                    items[other].count = 1;
                }}

                func range(pos items: &mut [Item], pos start: usize, pos end: usize)
                    requires(start < end, end < items.length())
                    writes(items[start..end])
                {{
                    items[start].count = 1;
                    items[end].count = 2;
                }}

                func open(pos items: &mut [Item]) requires(items.length() > 2) writes(items[1..])
                {{
                    items[1].count = 1;
                    items[2] = {{ count = 1, size = 1 }};
                    items[0].count = 2;
                }}
            "#
        ),
        &[
            "items[1].count = 3",
            "items[0].size = 2",
            "items[other].count = 3",
            "item.size = 2",
            "items[end].count = 2",
            "items[0].count = 2",
        ],
    );
}

#[test]
fn the_index_of_a_named_element_has_its_value_from_the_entry() {
    assert_exceeded(
        &format!(
            r#"{ELEMENTS}
                func add(pos list: &mut List) requires(list.length < 3) writes(list.items[list.length], list.length)
                {{
                    list.items[list.length].count = 1;
                    list.length += 1;
                }}

                func late(pos list: &mut List) requires(list.length < 3) writes(list.items[list.length], list.length)
                {{
                    list.length += 1;
                    list.items[list.length].count = 1;
                }}

                func moved(mut pos items: &mut [Item; 4], mut pos index: usize) requires(index < 3) writes(items[index])
                {{
                    index += 1;
                    items[index].count = 1;
                }}
            "#
        ),
        &[
            "list.items[list.length].count = 1",
            "items[index].count = 1",
        ],
    );
}

#[test]
fn a_body_passes_on_the_elements_that_its_clause_names() {
    assert_exceeded(
        &format!(
            r#"{ELEMENTS}
                func lent(pos items: &mut [Item; 4], pos index: usize) requires(index < 4) writes(items[index].count)
                {{
                    count_of(&mut items[index]);
                    one_of(items, index);
                    one_of(items, 0);
                }}

                func constant(pos items: &mut [Item; 4]) writes(items[1])
                {{
                    one_of(items, 1);
                    count_of(&mut items[1]);
                    count_of(&mut items[2]);
                }}

                func within(pos items: &mut [Item], pos start: usize, pos end: usize)
                    requires(start < end, end < items.length())
                    writes(items[start..end])
                {{
                    some_of(items, start, end);
                    some_of(items, start, end + 1);
                    some_of(&mut items[start..end], 0, 1);
                }}

                func shelf(pos shelf: &mut Shelf) requires(shelf.items.length() > 3) writes(shelf.items[2])
                {{
                    shelf.items[2].count = 1;
                    shelf.items[3].count = 1;
                }}

                func length(pos shelf: &mut Shelf) writes(shelf.items[2]) {{ shelf.length = 1; }}
            "#
        ),
        &[
            "one_of(items, 0)",
            "count_of(&mut items[2])",
            "some_of(items, start, end + 1)",
            "shelf.items[3].count = 1",
            "shelf.length = 1",
        ],
    );
}

#[test]
fn an_element_behind_a_box_is_not_another_one() {
    assert_exceeded(
        &format!(
            r#"{ELEMENTS}
                struct Crate {{ mut items: box ([Item; 2]); }}

                func named(pos crate_: &mut Crate) writes(crate_.items.*[0]) {{ crate_.items.*[0].count = 1; }}
                func other(pos crate_: &mut Crate) writes(crate_.items.*[0]) {{ crate_.items.*[1].count = 1; }}
            "#
        ),
        &["crate_.items.*[1].count = 1"],
    );
}

#[test]
fn a_change_through_a_returned_borrow_counts_for_the_elements_that_the_call_borrowed() {
    assert_exceeded(
        &format!(
            r#"{ELEMENTS}
                func lend(pos items: &mut [Item; 4], pos index: usize) -> &mut Item
                    requires(index < 4)
                    borrows(&mut items[index])
                    writes()
                {{
                    return &mut items[index];
                }}

                func named(pos items: &mut [Item; 4], pos index: usize) requires(index < 4) writes(items[index])
                {{
                    let item = lend(items, index);

                    item.count = 1;
                }}

                func other(pos items: &mut [Item; 4], pos index: usize) requires(index < 4) writes(items[index])
                {{
                    let item = lend(items, 1);

                    item.count = 2;
                }}
            "#
        ),
        &["item.count = 2"],
    );
}

#[test]
fn a_raw_pointer_to_an_element_changes_only_that_element() {
    assert_exceeded(
        &format!(
            r#"{ELEMENTS}
                using core.memory;

                trusted func ready(pos pointer: DataPointer<Item>) executes(pure, total)
                    ensures(
                        trusted core.memory.valid_write<Item>(pointer = pointer, count = 1),
                        trusted core.memory.aligned_for<Item>(pointer = pointer),
                    )
                {{
                }}

                trusted func literal(pos items: &mut [Item; 4]) writes(items[1]) uses(raw_memory, unchecked_init)
                {{
                    let named = core.memory.address_of_mut<Item>(&mut items[1]);
                    let other = core.memory.address_of_mut<Item>(&mut items[2]);

                    ready(named);
                    ready(other);

                    trusted core.memory.write<Item>(named, {{ count = 1, size = 1 }});
                    trusted core.memory.write<Item>(other, {{ count = 2, size = 1 }});
                }}

                trusted func input(pos items: &mut [Item; 4], pos index: usize, pos next: usize)
                    requires(index < 4, next < 4)
                    writes(items[index])
                    uses(raw_memory, unchecked_init)
                {{
                    let named = core.memory.address_of_mut<Item>(&mut items[index]);

                    ready(named);
                    trusted core.memory.write<Item>(named, {{ count = 3, size = 1 }});

                    let other = core.memory.address_of_mut<Item>(&mut items[next]);

                    ready(other);
                    trusted core.memory.write<Item>(other, {{ count = 4, size = 1 }});
                }}
            "#
        ),
        &[
            "core.memory.write<Item>(other, { count = 2, size = 1 })",
            "core.memory.write<Item>(other, { count = 4, size = 1 })",
        ],
    );
}

#[test]
fn an_implementation_changes_only_the_elements_that_its_trait_names() {
    for (contract, own, body, expected) in [
        ("items[0]", "items[1]", "items[1].count = 1", &["items[1].count = 1"][..]),
        ("items[0]", "items[0].count", "items[0].count = 1", &[]),
        ("items[0..2]", "items[1]", "items[1].count = 1", &[]),
        ("items[0..2]", "items[2]", "items[2].count = 1", &["items[2].count = 1"]),
        (
            "items[0..2]",
            "items[index]",
            "items[index].count = 1",
            &["items[index].count = 1"],
        ),
        ("items[1]", "items[0..2]", "items[0].count = 1", &["items[0].count = 1"]),
        ("items[index]", "items[index].count", "items[index].count = 1", &[]),
        ("items[index]", "items[1]", "items[1].count = 1", &["items[1].count = 1"]),
    ] {
        assert_exceeded(
            &format!(
                r#"{ELEMENTS}
                struct Changer {{ mut count: i64; }}

                trait Change
                {{
                    mut func change(pos items: &mut [Item; 4], pos index: usize)
                        requires(index < 4)
                        writes(self, {contract});
                }}

                impl ChangerChange = Changer(Change)
                {{
                    mut func change(pos items: &mut [Item; 4], pos index: usize) writes(self, {own}) {{ {body}; }}
                }}
            "#
            ),
            expected,
        );
    }
}

#[test]
fn a_group_changes_only_the_elements_that_the_outer_clause_names() {
    for (outer, inner, body, expected) in [
        ("items[0]", "items[1]", "items[1].count = 1", &["items[1].count = 1"][..]),
        ("items[0]", "items[1]", "items[0].count = 1", &["items[0].count = 1"]),
        ("items[0..2]", "items[1]", "items[1].count = 1", &[]),
        ("items[1]", "items[0..2]", "items[1].count = 1", &[]),
        ("items", "items[index]", "items[index].count = 1", &[]),
        (
            "items[index]",
            "items[other]",
            "items[other].count = 1",
            &["items[other].count = 1"],
        ),
    ] {
        assert_exceeded(
            &format!(
                r#"{ELEMENTS}
                func change(pos items: &mut [Item; 4], pos index: usize, pos other: usize, now: bool)
                    requires(index < 4, other < 4)
                    writes({outer})
                    when(now) {{ writes({inner}) }}
                {{
                    if now {{ {body}; }}
                }}
            "#
            ),
            expected,
        );
    }
}

#[test]
fn two_clauses_name_only_the_elements_that_both_name() {
    assert_exceeded(
        &format!(
            r#"{ELEMENTS}
                func apart(pos items: &mut [Item; 4]) writes(items[0]) writes(items[1]) {{ items[1].count = 1; }}
                func within(pos items: &mut [Item; 4]) writes(items[0..2]) writes(items[1]) {{ items[1].count = 2; }}
            "#
        ),
        &["items[1].count = 1"],
    );
}

#[test]
fn a_call_can_change_an_element_that_two_groups_name_with_different_indexes() {
    assert_eq!(
        unproven_calls(
            &format!(
                r#"{DECLARATIONS}{ELEMENTS}
                func high(pos value: i64) requires(value > 5) {{}}

                func change(pos items: &mut [Item; 4], pos left: usize, pos right: usize, a: bool, b: bool)
                    requires(left < 4, right < 4)
                    when(a) {{ writes(items[left]) }}
                    when(b) {{ writes(items[right]) }}
                {{
                    if left == right {{ items[left].count = 1; }}
                }}

                func caller(pos items: &mut [Item; 4]) requires(items[1].count > 5)
                {{
                    change(items, 1, 1, a = true, b = true);
                    high(items[1].count);
                }}
            "#
            ),
            &[],
        ),
        ["high(items[1].count)"]
    );
}

#[test]
fn a_call_that_changes_an_element_leaves_the_others_as_they_are() {
    assert_eq!(
        unproven_calls(
            &format!(
                r#"{DECLARATIONS}{ELEMENTS}
                func high(pos value: i64) requires(value > 5) {{}}
                func first(pos items: &mut [Item; 4]) writes(items[0].count) {{ items[0].count = 1; }}

                func literal(pos items: &mut [Item; 4])
                    requires(items[0].count > 5, items[0].size > 5, items[1].count > 5)
                {{
                    first(items);
                    high(items[0].size);
                    high(items[1].count);
                    high(items[0].count);
                }}

                func input(pos items: &mut [Item; 4], pos index: usize, pos other: usize)
                    requires(index < 4, other < 4, index != other)
                    requires(items[index].count > 5, items[index].size > 5, items[other].count > 5)
                {{
                    one_of(items, index);
                    high(items[index].size);
                    high(items[other].count);
                    high(items[index].count);
                }}
            "#
            ),
            &[]
        ),
        ["high(items[0].count)", "high(items[index].count)"],
    );
}

#[test]
fn an_input_can_select_the_element_of_a_static_that_a_clause_names() {
    assert_exceeded(
        &format!(
            r#"{STATICS}{ELEMENTS}
                static CELLS: [core.atomic.Atomic<usize>; 2] =
                    [core.atomic.initialize<usize>(0), core.atomic.initialize<usize>(0)];

                func bump_one(pos list: &List) requires(list.length < 2) writes(CELLS[list.length])
                {{
                    bump(&CELLS[list.length]);
                    bump(&COUNT);
                }}

                func bump_first(pos list: &List) writes(CELLS[0], list) {{ bump(&CELLS[0]); }}
                func caller(pos list: &List) requires(list.length < 2) writes(CELLS) {{ bump_one(list); }}
            "#
        ),
        &["bump(&COUNT)"],
    );
}

#[test]
fn a_body_changes_only_the_elements_of_statics_that_its_clause_names() {
    const CELLS: &str = r#"
        struct Table { cells: [core.atomic.Atomic<usize>; 2]; }

        static CELLS: [core.atomic.Atomic<usize>; 2] =
            [core.atomic.initialize<usize>(0), core.atomic.initialize<usize>(0)];
        static TABLE: Table = { cells = [core.atomic.initialize<usize>(0), core.atomic.initialize<usize>(0)] };

        func at(pos index: usize) requires(index < 2) writes(CELLS[index]) { bump(&CELLS[index]); }
    "#;

    for (clause, call, valid) in [
        ("CELLS[0]", "bump(&CELLS[0])", true),
        ("CELLS[0]", "bump(&CELLS[1])", false),
        ("CELLS[index]", "bump(&CELLS[index])", true),
        ("CELLS[index]", "bump(&CELLS[other])", false),
        ("CELLS[1..]", "bump(&CELLS[1])", true),
        ("CELLS[1..]", "bump(&CELLS[0])", false),
        ("TABLE.cells[1]", "bump(&TABLE.cells[1])", true),
        ("TABLE.cells[1]", "bump(&TABLE.cells[0])", false),
        ("CELLS", "bump(&CELLS[other])", true),
        ("static", "bump(&CELLS[other])", true),
        // What a call changes there follows from its own clause.
        ("CELLS[index]", "at(index)", true),
        ("CELLS[index]", "at(other)", false),
        ("CELLS[1]", "at(1)", true),
        ("CELLS[1]", "at(0)", false),
        ("CELLS[1..]", "at(1)", true),
    ] {
        let source = format!(
            r#"{STATICS}{CELLS}
                func body(pos index: usize, pos other: usize)
                    requires(index < 2, other < 2)
                    writes({clause})
                {{
                    {call};
                }}
            "#
        );

        assert_exceeded(
            &source,
            if valid {
                &[]
            } else {
                std::slice::from_ref(&call)
            },
        );
    }
}
