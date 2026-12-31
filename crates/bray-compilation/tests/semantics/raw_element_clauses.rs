//! Clauses that name elements behind raw pointers.

use std::collections::BTreeSet;

use bray_diagnostics::{DiagnosticKind, SeverityKind};
use bray_testing::assert_goal_state_diagnostic;

use crate::test_support::compilation;

const DECLARATIONS: &str = "
    trusted module app;
    using core.memory;

    struct Item { mut count: i64; mut size: i64; }
    struct Window { mut address: DataPointer<Item>; mut other: i64; }
    @parts(Copyable) struct Pair { mut first: DataPointer<Item>; mut second: DataPointer<Item>; }

    func set(pos item: &mut Item) writes(item) { item.count = 1; }
";

/// A function that has to keep its clause, or has to break it.
struct Case {
    inputs: &'static str,
    /// The pointer whose first three elements the function may use.
    pointer: &'static str,
    clause: &'static str,
    body: &'static str,
    keeps: bool,
}

const fn case(
    inputs: &'static str,
    pointer: &'static str,
    clause: &'static str,
    body: &'static str,
    keeps: bool,
) -> Case {
    Case { inputs, pointer, clause, body, keeps }
}

/// Returns a `requires(...)` clause with all that raw memory needs for the first three elements at a pointer.
fn usable(pointer: &str) -> String {
    let counted = [
        "valid_read",
        "valid_write",
        "initialized_range_as",
        "exclusive_alias_valid",
        "epoch_current",
        "synchronized_access",
        "movement_stable",
        "finalization_pending",
    ]
    .map(|condition| format!("trusted core.memory.{condition}<Item>(pointer = {pointer}, count = 3)"))
    .join(", ");

    format!("requires(trusted core.memory.aligned_for<Item>(pointer = {pointer}), {counted})")
}

/// Asserts that exactly the functions break their clause that a case says it of, and that nothing else is wrong.
fn assert_cases(declarations: &str, result: &str, kind: DiagnosticKind, cases: &[Case]) {
    let functions = cases.iter().map(|case| {
        let Case { inputs, pointer, clause, body, .. } = case;

        let mut capabilities = vec!["raw_memory"];

        if body.contains("&mut") {
            capabilities.push("unchecked_alias");
        }

        if body.contains("memory.write") || body.contains("memory.copy") {
            capabilities.push("unchecked_init");
        }

        if body.contains("reinterpret") {
            capabilities.push("layout_reinterpret");
        }

        // A call of another declaration needs no capability itself.
        let uses = match body.contains("call_") {
            true => String::new(),
            false => format!("uses({})", capabilities.join(", ")),
        };

        let bounds = if *inputs == INDEXED {
            "requires(index < 3, other < 3)"
        } else {
            ""
        };

        format!(
            "trusted func checked({inputs}){result} {} {bounds} {clause} {uses} {{ {body} }}\n",
            usable(pointer)
        )
    });

    let functions = functions
        .enumerate()
        .map(|(index, function)| function.replacen("checked", &format!("checked_{index}"), 1))
        .collect::<Vec<_>>();

    let mut source = format!("{DECLARATIONS}{declarations}");

    let starts = functions
        .iter()
        .map(|function| {
            let start = source.len();

            source.push_str(function);

            start
        })
        .collect::<Vec<_>>();

    let compilation = compilation(&source);
    let mut broken = BTreeSet::new();

    for diagnostic in compilation.check_diagnostics() {
        if diagnostic.severity() != SeverityKind::Error {
            continue;
        }

        let span = diagnostic.primary_span().expect("an error has a source");
        let at = compilation.text_span(span).range().start().bytes() as usize;
        let function = starts.partition_point(|start| *start <= at);

        assert_eq!(diagnostic.kind(), kind, "{}", functions[function.saturating_sub(1)]);
        assert_goal_state_diagnostic(diagnostic);

        broken.insert(function - 1);
    }

    for (index, case) in cases.iter().enumerate() {
        assert_eq!(!broken.contains(&index), case.keeps, "{}", functions[index]);
    }
}

const WINDOW: &str = "pos window: &mut Window";
const INDEXED: &str = "pos window: &mut Window, pos index: usize, pos other: usize";
const POINTER: &str = "pos pointer: DataPointer<Item>";
const PAIR: &str = "pos pair: &mut Pair";

#[test]
fn a_write_through_a_raw_pointer_stays_in_the_elements_that_the_clause_names() {
    let at = "window.address";

    assert_cases(
        "",
        "",
        DiagnosticKind::CheckingWriteSetExceeded,
        &[
            case(
                WINDOW,
                at,
                "writes(window.address[1])",
                "trusted window.address[1].count = 1;",
                true,
            ),
            case(
                WINDOW,
                at,
                "writes(window.address)",
                "trusted window.address[1].count = 1;",
                true,
            ),
            case(WINDOW, at, "writes(window)", "trusted window.address[1].count = 1;", true),
            case(
                WINDOW,
                at,
                "writes(window.address[0..2])",
                "trusted window.address[1].count = 1;",
                true,
            ),
            case(
                WINDOW,
                at,
                "writes(window.address[0])",
                "trusted window.address[1].count = 1;",
                false,
            ),
            case(
                WINDOW,
                at,
                "writes(window.address[2..])",
                "trusted window.address[1].count = 1;",
                false,
            ),
            case(
                WINDOW,
                at,
                "writes(window.address[1].size)",
                "trusted window.address[1].count = 1;",
                false,
            ),
            case(
                WINDOW,
                at,
                "writes(window.other)",
                "trusted window.address[1].count = 1;",
                false,
            ),
            case(WINDOW, at, "writes()", "trusted window.address[1].count = 1;", false),
            // The target of a pointer is the first element that it addresses.
            case(
                WINDOW,
                at,
                "writes(window.address.*)",
                "trusted window.address[0].count = 1;",
                true,
            ),
            case(
                WINDOW,
                at,
                "writes(window.address[0])",
                "trusted window.address.*.count = 1;",
                true,
            ),
            case(
                WINDOW,
                at,
                "writes(window.address.*)",
                "trusted window.address[1].count = 1;",
                false,
            ),
            case(
                WINDOW,
                at,
                "writes(window.address[1..])",
                "trusted window.address.*.count = 1;",
                false,
            ),
            case(POINTER, "pointer", "writes(pointer[1])", "trusted pointer[1].count = 1;", true),
            case(POINTER, "pointer", "writes(pointer.*)", "trusted pointer[1].count = 1;", false),
            case(
                PAIR,
                "pair.second",
                "writes(pair.first)",
                "trusted pair.second.*.count = 1;",
                false,
            ),
            // Only the value that an index has when the body starts counts.
            case(
                INDEXED,
                at,
                "writes(window.address[index])",
                "trusted window.address[index].count = 1;",
                true,
            ),
            case(
                INDEXED,
                at,
                "writes(window.address[index])",
                "trusted window.address[other].count = 1;",
                false,
            ),
            // A borrow, a call that gets one, and a range.
            case(
                WINDOW,
                at,
                "writes(window.address[1])",
                "set(trusted &mut window.address[1]);",
                true,
            ),
            case(
                WINDOW,
                at,
                "writes(window.address[0])",
                "set(trusted &mut window.address[1]);",
                false,
            ),
            case(
                WINDOW,
                at,
                "writes(window.address[1])",
                "let item = trusted &mut window.address[1]; item.count = 1;",
                true,
            ),
            case(
                WINDOW,
                at,
                "writes(window.address[0])",
                "let item = trusted &mut window.address[1]; item.count = 1;",
                false,
            ),
            case(
                WINDOW,
                at,
                "writes(window.address[2])",
                "let items = trusted &mut window.address[1..3]; items[1].count = 1;",
                true,
            ),
            case(
                WINDOW,
                at,
                "writes(window.address[1])",
                "let items = trusted &mut window.address[1..3]; items[1].count = 1;",
                false,
            ),
        ],
    );
}

#[test]
fn a_memory_operation_stays_in_the_elements_that_the_clause_names() {
    const WRITE: &str = "trusted core.memory.write<Item>(window.address, { count = 1, size = 1 });";

    const MOVED: &str = "trusted core.memory.write<Item>(
        core.memory.offset<Item>(window.address, elements = 1),
        { count = 1, size = 1 },
    );";

    let at = "window.address";

    assert_cases(
        "",
        "",
        DiagnosticKind::CheckingWriteSetExceeded,
        &[
            case(WINDOW, at, "writes(window.address[0])", WRITE, true),
            case(WINDOW, at, "writes(window.address.*)", WRITE, true),
            case(WINDOW, at, "writes(window.address[1])", WRITE, false),
            case(WINDOW, at, "writes(window.other)", WRITE, false),
            case(WINDOW, at, "writes(window.address[1])", MOVED, true),
            case(WINDOW, at, "writes(window.address[0])", MOVED, false),
        ],
    );
}

#[test]
fn a_call_that_gets_a_raw_pointer_stays_in_the_elements_that_the_clause_names() {
    let declarations = [
        (POINTER, "call_target", "pointer", "pointer.*", "pointer.*"),
        (POINTER, "call_whole", "pointer", "pointer", "pointer[1]"),
        (
            WINDOW,
            "call_window",
            "window.address",
            "window.address[1]",
            "window.address[1]",
        ),
        ("pos pair: Pair", "call_value", "pair.first", "pair.first", "pair.first[1]"),
        (
            "pos pair: Pair",
            "call_value_element",
            "pair.first",
            "pair.first[1]",
            "pair.first[1]",
        ),
        ("pos pair: &Pair", "call_shared", "pair.first", "pair.first", "pair.first[1]"),
        (
            "pos pair: &Pair",
            "call_shared_element",
            "pair.first",
            "pair.first[1]",
            "pair.first[1]",
        ),
    ]
    .map(|(inputs, name, pointer, clause, place)| {
        format!(
            "trusted func {name}({inputs}) {} writes({clause}) uses(raw_memory) {{ trusted {place}.count = 1; }}\n",
            usable(pointer)
        )
    })
    .concat();

    let at = "window.address";
    let first = "pair.first";
    let copied = "pos pair: &Pair";

    assert_cases(
        &declarations,
        "",
        DiagnosticKind::CheckingWriteSetExceeded,
        &[
            case(
                WINDOW,
                at,
                "writes(window.address[0])",
                "trusted call_target(window.address);",
                true,
            ),
            case(
                WINDOW,
                at,
                "writes(window.address[1])",
                "trusted call_target(window.address);",
                false,
            ),
            case(
                WINDOW,
                at,
                "writes(window.other)",
                "trusted call_target(window.address);",
                false,
            ),
            case(
                WINDOW,
                at,
                "writes(window.address)",
                "trusted call_whole(window.address);",
                true,
            ),
            case(
                WINDOW,
                at,
                "writes(window.address[0])",
                "trusted call_whole(window.address);",
                false,
            ),
            case(WINDOW, at, "writes(window.address[1])", "trusted call_window(window);", true),
            case(WINDOW, at, "writes(window.address[0])", "trusted call_window(window);", false),
            // A pointer in a value leads to the same memory as the pointer itself.
            case(copied, first, "writes(pair.first)", "trusted call_value(pair.*);", true),
            case(copied, first, "writes(pair.first[1])", "trusted call_value(pair.*);", false),
            case(copied, first, "writes(pair.second)", "trusted call_value(pair.*);", false),
            case(
                copied,
                first,
                "writes(pair.first[1])",
                "trusted call_value_element(pair.*);",
                true,
            ),
            case(
                copied,
                first,
                "writes(pair.first[0])",
                "trusted call_value_element(pair.*);",
                false,
            ),
            case(copied, first, "writes(pair.first)", "trusted call_shared(pair);", true),
            case(copied, first, "writes(pair.second)", "trusted call_shared(pair);", false),
            case(
                copied,
                first,
                "writes(pair.first[1])",
                "trusted call_shared_element(pair);",
                true,
            ),
            case(
                copied,
                first,
                "writes(pair.first[0])",
                "trusted call_shared_element(pair);",
                false,
            ),
            case(copied, first, "writes()", "trusted call_shared(pair);", false),
        ],
    );
}

#[test]
fn a_result_borrows_only_the_raw_elements_that_an_entry_names() {
    let at = "window.address";

    assert_cases(
        "",
        " -> &mut Item",
        DiagnosticKind::CheckingUndeclaredResultBorrow,
        &[
            case(
                WINDOW,
                at,
                "borrows(&mut window.address[0])",
                "return trusted &mut window.address[0];",
                true,
            ),
            case(
                WINDOW,
                at,
                "borrows(&mut window.address[0])",
                "return trusted &mut window.address[1];",
                false,
            ),
            case(
                WINDOW,
                at,
                "borrows(&mut window.address[0..2])",
                "return trusted &mut window.address[1];",
                true,
            ),
            case(
                WINDOW,
                at,
                "borrows(&mut window.address.*)",
                "return trusted &mut window.address.*;",
                true,
            ),
            case(
                WINDOW,
                at,
                "borrows(&mut window.address.*)",
                "return trusted &mut window.address[1];",
                false,
            ),
            case(
                PAIR,
                "pair.first",
                "borrows(&mut pair.first)",
                "return trusted &mut pair.first[1];",
                true,
            ),
            case(
                PAIR,
                "pair.second",
                "borrows(&mut pair.first)",
                "return trusted &mut pair.second.*;",
                false,
            ),
        ],
    );

    let cases = [
        ("shelf.own.address", "return trusted &mut shelf.own.address[0];", true),
        ("shelf.own.address", "return trusted &mut shelf.own.address[1];", false),
        ("shelf.other.address", "return trusted &mut shelf.other.address[0];", false),
    ];

    for inputs in ["pos shelf: &mut Shelf", "pos shelf: Shelf"] {
        assert_cases(
            "struct Shelf { own: &mut Window; other: &mut Window; }\n",
            " -> &mut Item",
            DiagnosticKind::CheckingUndeclaredResultBorrow,
            &cases.map(|(at, body, keeps)| case(inputs, at, "borrows(&mut shelf.own.address[0])", body, keeps)),
        );
    }
}
