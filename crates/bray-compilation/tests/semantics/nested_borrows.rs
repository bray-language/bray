use bray_diagnostics::DiagnosticKind;

use super::support::fixtures::assert_source_errors;

const DECLARATIONS: &str = r#"
    module app;

    @parts(Copyable)
    struct Node { id: i32; mut next: (&Node)?; }

    struct Slot<T> { mut value: T; }

    func put<T>(pos slot: &mut Slot<T>, pos value: T) with(disposable<T>()) { slot.value = value; }
    func value_of<T>(pos slot: &Slot<T>) -> &T { return &slot.value; }
    func first_of<T>(pos items: &[T]) -> (&T)? { for item in items.* { return item; } return none; }
    func pass<T>(pos value: T) -> T { return value; }

    func put_and_look<T>(pos slot: &mut Slot<T>, pos value: T) -> &T with(disposable<T>())
    {
        slot.value = value;

        return &slot.value;
    }

    trait Link { func follow() -> (&Node)?; }

    impl NodeLink = Node(Link) { func follow() -> (&Node)? { return self.next; } }

    func follow_value<T>(pos slot: &Slot<T>) -> (&Node)? with(T: Link) { return slot.value.follow(); }
"#;

/// The ways to get `inner` through other values. `first` is a node that borrows it.
const READS: &[&str] = &[
    "let slot: Slot<&Node> = { value = first }; found = value_of<&Node>(&slot).next;",
    "let slot: Slot<&Node> = { value = first }; let value = value_of<&Node>(&slot); found = value.next;",
    "let mut slot: Slot<&Node> = { value = root }; put<&Node>(&mut slot, first); found = slot.value.next;",
    "let mut slot: Slot<&Node> = { value = root }; found = put_and_look<&Node>(&mut slot, first).next;",
    "let mut slot: Slot<&Node> = { value = root }; put<&Node>(&mut slot, first); \
        found = value_of<&Node>(&slot).next;",
    "let items: [&Node; 1] = [first]; if let ?item = first_of<&Node>(&items[..]) { found = item.next; }",
    "let slot: Slot<&Node> = { value = first }; let moved = pass<Slot<&Node>>(slot); \
        found = value_of<&Node>(&moved).next;",
    "let slot: Slot<Node> = { value = first.* }; found = value_of<Node>(&slot).next;",
];

/// Returns a function that reads the borrow of `inner` and uses it after the block. `outer` and `local` stand before the
/// block and in it.
fn reading(outer: &str, local: &str, read: &str) -> String {
    format!(
        r#"{DECLARATIONS}
        func subject(pos root: &Node) -> i32
        {{
            {outer}

            let mut found: (&Node)? = root;

            {{
                {local}

                let node: Node = {{ id = 2, next = &inner }};
                let first = &node;

                {read}
            }}

            if let ?node = found
            {{
                return node.id;
            }}

            return 0;
        }}"#
    )
}

const INNER: &str = "let inner: Node = { id = 1, next = none };";

#[test]
fn a_borrow_outlives_the_values_around_it() {
    for read in READS {
        assert_source_errors(&reading(INNER, "", read), &[], read);
    }
}

#[test]
fn a_borrow_read_through_other_values_ends_with_its_storage() {
    for read in READS {
        assert_source_errors(
            &reading("", INNER, read),
            &[(DiagnosticKind::CheckingEscapingStorageDependency, "&inner")],
            read,
        );
    }
}

#[test]
fn a_function_can_return_a_lent_borrow_from_a_local_value() {
    let bodies = [
        "let items: [&Slot<&T>; 1] = [one]; for item in items { return item.*; } return one;",
        "let items: [&Slot<&T>; 1] = [one]; if let ?item = first_of<&Slot<&T>>(&items[..]) { return item.*; } return one;",
        "let slot: Slot<&Slot<&T>> = { value = one }; return value_of<&Slot<&T>>(&slot).*;",
    ];

    for body in bodies {
        let source = format!("{DECLARATIONS} func subject<T>(pos one: &Slot<&T>) -> &Slot<&T> {{ {body} }}");

        assert_source_errors(&source, &[], body);
    }
}

#[test]
fn a_value_that_knows_a_trait_can_give_away_what_it_borrows() {
    let read = "let slot: Slot<Node> = { value = first.* }; found = follow_value<Node>(&slot);";

    // The trait doesn't say that the result never borrows the value itself.
    assert_source_errors(
        &reading("", INNER, read),
        &[
            (DiagnosticKind::CheckingEscapingStorageDependency, "&inner"),
            (DiagnosticKind::CheckingEscapingStorageDependency, "&slot"),
        ],
        read,
    );
}
