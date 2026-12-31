//! Entries of a `borrows(...)` clause that name borrows stored in an input.

use std::collections::BTreeSet;

use bray_diagnostics::{DiagnosticKind, SeverityKind};
use bray_testing::assert_goal_state_diagnostic;

use crate::test_support::compilation;

const DECLARATIONS: &str = "
    module app;

    @parts(Copyable) struct Item { mut value: i32; }
    @parts(Copyable) struct Two { mut a: &Item; mut b: &Item; }
    @parts(Copyable) struct Slice { bytes: &[u8]; length: i32; }
    struct Window { items: &[Item; 2]; others: &[Item; 2]; }
    struct Nest { mut two: Two; c: &Item; }
    struct Holder { window: &Window; item: &Item; }
    struct Slot { mut inner: Two?; other: &Item; }
    struct Link { mut next: &Link; other: &Link; item: &Item; }
    struct Rows { mut rows: &mut [Two; 3]; other: &Item; }
    struct Lines { mut parts: Slice; other: &[u8]; }

    func swap(pos two: &mut Two) { let a = two.a; two.a = two.b; two.b = a; }
    func put(pos two: &mut Two, pos item: &Item) { two.a = item; }
    func pass(pos two: Two) -> &Item { return two.b; }
    func second(pos two: &mut Two) -> &Item borrows(two.b) { return two.b; }
    func field(pos two: &mut Two) -> &Item borrows(two.a) { return two.a; }
    func field_value(pos two: Two) -> &Item borrows(two.a) { return two.a; }
    func row(pos rows: &mut Rows) -> &mut Two borrows(&mut rows.rows[0]) { return &mut rows.rows[0]; }
    func bytes_of(pos slice: &mut Slice) -> (&[u8])? borrows(slice.bytes) { return slice.bytes; }
";

/// Functions whose result keeps only what their clause names, as the inputs and the result, the clause and the body.
const KEPT: &[(&str, &str, &str)] = &[
    ("(pos two: &Two) -> &Item", "borrows(two.a)", "return two.a;"),
    ("(pos two: &Two) -> &i32", "borrows(two.a)", "return &two.a.value;"),
    ("(pos two: Two) -> &Item", "borrows(two.a)", "let copy = two; return copy.a;"),
    ("(pos two: &Two) -> (&Item)?", "borrows(two.a)", "return two.a;"),
    (
        "(pos two: &Two, first: bool) -> &Item",
        "borrows(two.a, two.b)",
        "if first { return two.a; } return two.b;",
    ),
    ("(pos items: &mut [&Item; 2]) -> &Item", "borrows(items[0])", "return items[0];"),
    ("(pos items: [&Item; 2]) -> &Item", "borrows(items[1])", "return items[1];"),
    ("(pos items: &[&Item; 2]) -> (&Item)?", "borrows(items[1])", "return items[1];"),
    (
        "(pos items: &[&Item; 2], at: usize) -> &Item",
        "borrows(items[at]) requires(at < 2)",
        "return items[at];",
    ),
    (
        "(pos window: &Window) -> &Item",
        "borrows(&window.items[0])",
        "return &window.items[0];",
    ),
    (
        "(pos window: Window) -> &Item",
        "borrows(&window.items[0])",
        "return &window.items[0];",
    ),
    (
        "(pos window: &Window) -> &Item",
        "borrows(window.items)",
        "return &window.items[1];",
    ),
    ("(pos nest: &Nest) -> &Item", "borrows(nest.two.a)", "return nest.two.a;"),
    (
        "(pos nest: &mut Nest) -> &Item",
        "borrows(nest.two.a)",
        "return field(&mut nest.two);",
    ),
    (
        "(pos nest: &mut Nest) -> &Item",
        "borrows(nest.two)",
        "return field(&mut nest.two);",
    ),
    (
        "(pos holder: Holder) -> &Item",
        "borrows(holder.window.items)",
        "return &holder.window.items[1];",
    ),
    (
        "(pos holder: Holder) -> &Item",
        "borrows(holder.window.items)",
        "let window = holder.window; return &window.items[1];",
    ),
    (
        "(pos two: &mut Two, pos next: &Item) -> &Item",
        "borrows(two.a)",
        "let old = two.a; two.a = next; return old;",
    ),
    ("(pos two: Two) -> &Item", "borrows(two.a)", "return field_value(two);"),
    (
        "(pos two: Two) -> Two",
        "borrows(two.a)",
        "return Two { a = two.a, b = two.a };",
    ),
    ("(pos slice: &Slice) -> Slice", "borrows(slice.bytes)", "return slice.*;"),
    ("(pos two: Two) -> Two", "borrows(two.a, two.b)", "return two;"),
    (
        "(pos nest: &Nest) -> Two",
        "borrows(nest.two.a, nest.two.b)",
        "return nest.two;",
    ),
    (
        "(pos lines: &mut Lines) -> Slice?",
        "borrows(lines.parts.bytes)",
        "return Slice { bytes = bytes_of(&mut lines.parts)?, length = 1 };",
    ),
    (
        "(pos slot: &mut Slot) -> (&Item)?",
        "borrows(slot.inner)",
        "if let ?mut inner = slot.inner { return inner.a; } return none;",
    ),
    (
        "(pos slot: &mut Slot) -> (&Item)?",
        "borrows(slot.inner)",
        "if let ?mut inner = slot.inner { return field(&mut inner); } return none;",
    ),
    (
        "(pos two: &mut Two, pos next: &Item) -> &Item",
        "borrows(two.a, next)",
        "two.a = next; return two.a;",
    ),
    (
        "(pos nest: &mut Nest) -> &Item",
        "borrows(nest.c)",
        "let first = field(&mut nest.two); nest.two.b = first; return nest.c;",
    ),
    (
        "(pos nest: &mut Nest, times: i32) -> &Item",
        "borrows(nest.two)",
        "let mut left = times; let mut found = nest.two.a; while left > 0 { found = field(&mut nest.two); left = left - 1; } return found;",
    ),
    (
        "(pos rows: &mut Rows) -> &mut Two",
        "borrows(&mut rows.rows[0])",
        "let two = row(rows); return two;",
    ),
    (
        "(pos rows: &mut Rows) -> &Item",
        "borrows(&mut rows.rows[0])",
        "let two = row(rows); return two.a;",
    ),
    (
        "(pos rows: &mut Rows) -> &mut Two",
        "borrows(&mut rows.rows[0])",
        "let two = row(rows); two.a = two.b; return two;",
    ),
];

/// Functions whose result keeps something else.
const BROKEN: &[(&str, &str, &str)] = &[
    ("(pos two: &mut Two) -> &Item", "borrows(two.a)", "return two.b;"),
    ("(pos two: &Two) -> &Item", "borrows(two.a)", "return two.b;"),
    ("(pos two: &Two) -> &i32", "borrows(two.a)", "return &two.b.value;"),
    ("(pos two: Two) -> &Item", "borrows(two.a)", "return two.b;"),
    ("(pos two: Two) -> &Item", "borrows(two.a)", "let copy = two; return copy.b;"),
    ("(pos two: &Two) -> (&Item)?", "borrows(two.a)", "return two.b;"),
    (
        "(pos two: &Two, first: bool) -> &Item",
        "borrows(two.a)",
        "if first { return two.a; } return two.b;",
    ),
    ("(pos items: &mut [&Item; 2]) -> &Item", "borrows(items[0])", "return items[1];"),
    ("(pos items: [&Item; 2]) -> &Item", "borrows(items[1])", "return items[0];"),
    ("(pos items: &[&Item; 2]) -> (&Item)?", "borrows(items[1])", "return items[0];"),
    (
        "(pos items: &[&Item; 2], at: usize) -> &Item",
        "borrows(items[at]) requires(at < 2)",
        "return items[0];",
    ),
    (
        "(pos window: &Window) -> &Item",
        "borrows(&window.items[0])",
        "return &window.items[1];",
    ),
    (
        "(pos window: Window) -> &Item",
        "borrows(&window.items[0])",
        "return &window.items[1];",
    ),
    (
        "(pos window: &Window) -> &Item",
        "borrows(window.items)",
        "return &window.others[1];",
    ),
    ("(pos nest: &Nest) -> &Item", "borrows(nest.two.a)", "return nest.two.b;"),
    (
        "(pos nest: &mut Nest) -> &Item",
        "borrows(nest.two.a)",
        "return second(&mut nest.two);",
    ),
    ("(pos nest: &mut Nest) -> &Item", "borrows(nest.two)", "return nest.c;"),
    (
        "(pos holder: Holder) -> &Item",
        "borrows(holder.window.items)",
        "return &holder.window.others[1];",
    ),
    (
        "(pos holder: Holder) -> &Item",
        "borrows(holder.window.items)",
        "let window = holder.window; return &window.others[1];",
    ),
    ("(pos two: &mut Two) -> &Item", "borrows(two.a)", "two.a = two.b; return two.a;"),
    (
        "(pos two: &mut Two) -> &Item",
        "borrows(two.a)",
        "let copy = (two.a, two.b); two.a = copy.1; return two.a;",
    ),
    ("(pos two: &mut Two) -> &Item", "borrows(two.a)", "swap(two); return two.a;"),
    ("(pos mut two: Two) -> &Item", "borrows(two.a)", "swap(&mut two); return two.a;"),
    (
        "(pos two: &mut Two) -> &Item",
        "borrows(two.a)",
        "let other = two.b; let a = &mut two.a; a.* = other; return two.a;",
    ),
    (
        "(pos two: &mut Two, times: i32) -> &Item",
        "borrows(two.a)",
        "let mut left = times; let mut found = two.a; while left > 0 { found = two.a; two.a = two.b; left = left - 1; } return found;",
    ),
    (
        "(pos two: Two) -> Two",
        "borrows(two.a)",
        "return Two { a = two.a, b = two.b };",
    ),
    ("(pos two: Two) -> Two", "borrows(two.a)", "return two;"),
    (
        "(pos nest: &mut Nest) -> (&Item)?",
        "borrows(nest.two.a)",
        "return second(&mut nest.two);",
    ),
    ("(pos nest: &Nest) -> Two", "borrows(nest.two.a)", "return nest.two;"),
    (
        "(pos nest: &mut Nest) -> &Item",
        "borrows(nest.two.a)",
        "let two = &mut nest.two; two.a = nest.c; return two.a;",
    ),
    (
        "(pos nest: &mut Nest) -> &Item",
        "borrows(nest.two.a)",
        "let two = &mut nest.two; two.a = nest.c; return nest.two.a;",
    ),
    (
        "(pos nest: &mut Nest) -> &Item",
        "borrows(nest.two)",
        "let list = &mut nest.two; put(list, nest.c); return list.a;",
    ),
    (
        "(pos nest: &mut Nest) -> &Item",
        "borrows(nest.two)",
        "put(&mut nest.two, nest.c); return nest.two.a;",
    ),
    (
        "(pos mut nest: Nest) -> &Item",
        "borrows(nest.two)",
        "let list = &mut nest.two; put(list, nest.c); return list.a;",
    ),
    (
        "(pos link: Link) -> &Item",
        "borrows(link.next.item)",
        "let next = link.next; return next.other.item;",
    ),
    (
        "(pos mut link: Link) -> &Item",
        "borrows(link.next.item)",
        "let next = link.next; link.next = next.other; return link.next.item;",
    ),
    (
        "(pos nest: &mut Nest) -> Two",
        "borrows(nest.two)",
        "let list = &mut nest.two; put(list, nest.c); return list.*;",
    ),
    (
        "(pos nest: &mut Nest) -> Two",
        "borrows(nest.two)",
        "let list = &mut nest.two; list.a = nest.c; return nest.two;",
    ),
    (
        "(pos nest: &mut Nest) -> &Item",
        "borrows(nest.two.a)",
        "swap(&mut nest.two); let b = nest.two.b; nest.two.a = b; return nest.two.a;",
    ),
    (
        "(pos two: &mut Two) -> &Item",
        "borrows(two.a)",
        "let b = pass(two.*); two.a = b; return two.a;",
    ),
    (
        "(pos rows: &mut Rows) -> &mut Two",
        "borrows(&mut rows.rows[1])",
        "let two = row(rows); return two;",
    ),
    (
        "(pos rows: &mut Rows) -> &Item",
        "borrows(&mut rows.rows[1])",
        "let two = row(rows); return two.a;",
    ),
    (
        "(pos rows: &mut Rows) -> &Item",
        "borrows(&mut rows.rows[0])",
        "let two = row(rows); two.a = rows.other; return two.a;",
    ),
];

/// Returns the functions that have an error among some functions. Every error is about what a result keeps.
fn rejected(functions: &[(&str, &str, &str)]) -> BTreeSet<usize> {
    let mut source = String::from(DECLARATIONS);

    let starts = functions
        .iter()
        .enumerate()
        .map(|(index, (types, clause, body))| {
            let start = source.len();

            source.push_str(&format!("func checked_{index}{types} {clause} {{ {body} }}\n"));

            start
        })
        .collect::<Vec<_>>();

    let compilation = compilation(&source);
    let mut rejected = BTreeSet::new();

    for diagnostic in compilation.check_diagnostics() {
        if diagnostic.severity() != SeverityKind::Error {
            continue;
        }

        assert_eq!(
            diagnostic.kind(),
            DiagnosticKind::CheckingUndeclaredResultBorrow,
            "{diagnostic:#?}"
        );

        assert_goal_state_diagnostic(diagnostic);

        let span = diagnostic.primary_span().expect("the error has a source");
        let at = compilation.text_span(span).range().start().bytes() as usize;
        let after = starts.partition_point(|start| *start <= at);

        rejected.insert(after.checked_sub(1).expect("the declarations have no error"));
    }

    rejected
}

/// Asserts that a function has an error, or that it has none.
fn assert_result(source: &str, broken: Option<DiagnosticKind>) {
    let compilation = compilation(&format!("{DECLARATIONS}{source}"));

    let errors = compilation
        .check_diagnostics()
        .iter()
        .filter(|diagnostic| diagnostic.severity() == SeverityKind::Error)
        .map(|diagnostic| diagnostic.kind())
        .collect::<Vec<_>>();

    assert_eq!(errors, Vec::from_iter(broken), "{source}");
}

#[test]
fn a_result_keeps_the_stored_borrows_that_its_clause_names() {
    let rejected = rejected(KEPT);

    assert!(
        rejected.is_empty(),
        "{:#?}",
        rejected.iter().map(|index| KEPT[*index]).collect::<Vec<_>>()
    );
}

#[test]
fn a_result_keeps_no_other_borrow_from_the_same_input() {
    let rejected = rejected(BROKEN);
    let accepted = (0..BROKEN.len()).filter(|index| !rejected.contains(index));

    assert_eq!(accepted.map(|index| BROKEN[index]).collect::<Vec<_>>(), []);
}

#[test]
fn an_implementation_keeps_the_stored_borrows_that_the_trait_names() {
    for (field, broken) in [
        ("a", None),
        ("b", Some(DiagnosticKind::CheckingUndeclaredResultBorrow)),
    ] {
        assert_result(
            &format!(
                "
                trait Choice {{ func choose(pos two: &Two) -> &Item borrows(two.a); }}
                struct Chooser {{ count: i32; }}
                impl Chooser(Choice) {{ func choose(pos two: &Two) -> &Item {{ return two.{field}; }} }}
                "
            ),
            broken,
        );
    }
}

#[test]
fn a_caller_can_change_what_the_clause_of_a_call_leaves_out() {
    for call in [
        "field(&mut two)",
        "field_value(two)",
        "field_value(Two { a = &x, b = &y })",
    ] {
        for (changed, broken) in [
            ("y", None),
            ("x", Some(DiagnosticKind::CheckingConflictingBorrow)),
        ] {
            assert_result(
                &format!(
                    "
                    func read(pos item: &Item) -> i32 {{ return item.value; }}

                    func caller() -> i32
                    {{
                        let mut x = Item {{ value = 1 }};
                        let mut y = Item {{ value = 2 }};
                        let mut two = Two {{ a = &x, b = &y }};
                        let found = {call};

                        {changed}.value = 3;

                        return read(found);
                    }}
                    "
                ),
                broken,
            );
        }
    }
}
