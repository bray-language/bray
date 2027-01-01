use bray_diagnostics::DiagnosticKind;

use super::support::fixtures::assert_source_errors;

const DECLARATIONS: &str = r#"
    module app;

    @parts(Copyable)
    struct Node { id: i32; next: (&Node)?; }

    // The value stays in memory that never ends, so a borrow of it lasts as long as the borrows in it.
    func keep<T>(pos value: T) -> &T with(disposable<T>()) { panic("no memory"); }

    func keep_beside<T>(pos other: &T, pos value: T) -> &T with(disposable<T>()) { panic("no memory"); }

    func next_of(pos node: &Node) -> (&Node)? { return node.next; }
    func id_of(pos node: &Node) -> i32 { return node.id; }
"#;

/// Checks the bodies of functions that get `root: &Node` and keep what they read from a node that borrows `inner`, which
/// ends before `found`.
fn assert_kept(bodies: &[&str], expected: &[(DiagnosticKind, &str)]) {
    for body in bodies {
        let source = format!(
            r#"{DECLARATIONS}
            func subject(pos root: &Node) -> i32
            {{
                let mut found: (&Node)? = root;

                {{
                    let inner: Node = {{ id = 1, next = none }};

                    {body}
                }}

                if let ?node = found
                {{
                    return node.id;
                }}

                return 0;
            }}"#
        );

        assert_source_errors(&source, expected, body);
    }
}

#[test]
fn a_borrow_in_a_value_that_a_call_keeps_still_ends_with_its_storage() {
    assert_kept(
        &[
            "let node = keep<Node>({ id = 2, next = &inner }); found = node.next;",
            "let node = keep<Node>({ id = 2, next = &inner }); let copy = node.*; found = copy.next;",
            "let node = keep<Node>({ id = 2, next = &inner }); found = next_of(node);",
            "let node = keep<Node>({ id = 2, next = &inner }); let other = &node.next; found = other.*;",
            "let last = keep<Node>({ id = 2, next = &inner }); let first = keep<Node>({ id = 3, next = last }); \
                if let ?node = next_of(first) { found = node.next; }",
            "let node = keep_beside<Node>(root, { id = 2, next = &inner }); found = node.next;",
        ],
        &[(DiagnosticKind::CheckingEscapingStorageDependency, "&inner")],
    );
}

#[test]
fn a_value_that_a_call_keeps_can_hold_borrows_that_last() {
    assert_kept(
        &[
            "let node = keep<Node>({ id = 2, next = root }); found = node.next;",
            "let node = keep<Node>({ id = 2, next = root }); found = next_of(node);",
            "let node = keep<Node>({ id = id_of(&inner), next = root }); found = node;",
            "let node = keep<Node>({ id = 2, next = &inner }); _ = node.id;",
        ],
        &[],
    );
}
