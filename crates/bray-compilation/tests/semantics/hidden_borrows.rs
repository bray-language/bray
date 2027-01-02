use bray_diagnostics::{DiagnosticKind, DiagnosticNoteKind};
use bray_testing::assert_goal_state_diagnostic_kind;

use super::support::fixtures::source_errors;
use crate::test_support::compilation;

const DECLARATIONS: &str = r#"
    module app;

    using core.memory;

    struct Node { mut link: (&u32)?; mut value: u32; }
    struct Cell<E> { mut item: E?; }

    trait Combine { consume func combine(pos other: Self); }
    trait Copying { mut func copy_part(); }
    trait Sink<E> { mut func put(pos item: E); }
    trait Render<D> { func render(pos destination: &mut D); }
"#;

/// Checks declarations and compares the source of each borrow that they store behind a borrow that a trait hides.
fn assert_hidden(declarations: &str, expected: &[&str]) {
    let source = format!("{DECLARATIONS}{declarations}");

    let expected = expected
        .iter()
        .map(|text| (DiagnosticKind::CheckingHiddenBorrowStore, (*text).to_owned()))
        .collect::<Vec<_>>();

    assert_eq!(source_errors(&source), expected, "{declarations}");
}

#[test]
fn an_implementation_cannot_store_a_borrow_behind_one_that_its_trait_hides() {
    for (declarations, store) in [
        (
            "impl &mut Node(Combine) { consume func combine(pos other: Self) { self.link = &other.value; } }",
            "self.link = &other.value",
        ),
        // The implementation writes out what the trait calls `Self` or `T`.
        (
            "impl &mut Node(Combine) { consume func combine(pos other: &mut Node) { other.link = self.link; } }",
            "other.link = self.link",
        ),
        (
            "trait Join<T> { func join(pos a: T, pos b: T); }
             struct Joiner {}
             impl Joiner(Join<&mut Node>) { func join(pos a: &mut Node, pos b: &mut Node) { a.link = b.link; } }",
            "a.link = b.link",
        ),
        // A call that the implementation makes stores it.
        (
            "func link(pos left: &mut Node, pos right: &u32) { left.link = right; }
             struct Owner { node: &mut Node; }
             func join(pos left: Owner, pos right: Owner) { left.node.link = &right.node.value; }
             impl Owner(Combine) { consume func combine(pos other: Self) { join(self, other); } }",
            "join(self, other)",
        ),
        (
            "struct Lent<E> { cell: &mut Cell<E>; }
             impl Lent<E>(Sink<E>) with(disposable<E>()) { mut func put(pos item: E) { self.cell.item = item; } }",
            "self.cell.item = item",
        ),
        // Both borrows are inside the same input.
        (
            "struct Both<T> { from: &[T]; into: &mut [T]; }
             impl Both<T>(Copying) with(T: Copyable, disposable<T>())
             {
                 mut func copy_part()
                 {
                     if self.from.length() >= 1 && self.into.length() >= 1 { self.into[0] = self.from[0]; }
                 }
             }",
            "self.into[0] = self.from[0]",
        ),
        // Both borrows are behind the same borrow.
        (
            "struct Links { first: &mut Node; second: &mut Node; }
             impl &mut Links(Combine)
             { consume func combine(pos other: Self) { self.first.link = self.second.link; } }",
            "self.first.link = self.second.link",
        ),
        (
            "struct Links { mut own: (&u32)?; first: &mut Node; }
             impl &mut Links(Combine)
             { consume func combine(pos other: Self) { self.first.link = self.own; } }",
            "self.first.link = self.own",
        ),
        (
            "struct Links { first: &mut Node; second: &mut Node; }
             func link(pos left: &mut Node, pos right: (&u32)?) { left.link = right; }
             impl Links(Copying) { mut func copy_part() { link(self.first, self.second.link); } }",
            "link(self.first, self.second.link)",
        ),
        (
            "struct Links { first: &mut Node; second: &mut Node; }
             impl &mut Links(Combine)
             {
                 consume func combine(pos other: Self)
                 {
                     let link = self.first.link;
                     let mut links = self;

                     links = other;
                     links.first.link = link;
                 }
             }",
            "links.first.link = link",
        ),
        // After the exchange, the first borrow leads to what the second one did.
        (
            "struct Rows<T> { mut first: &mut [T]; mut second: &mut [T]; }
             func exchange<T>(pos rows: &mut Rows<T>) {}
             impl &mut Rows<T>(Combine) with(T: Copyable, disposable<T>())
             {
                 consume func combine(pos other: Self)
                 {
                     if self.first.length() >= 2
                     {
                         let moved = self.first[0];

                         exchange(self);

                         if self.first.length() >= 2 { self.first[1] = moved; }
                     }
                 }
             }",
            "self.first[1] = moved",
        ),
    ] {
        assert_hidden(declarations, &[store]);
    }
}

#[test]
fn an_implementation_can_store_what_generic_code_sees_or_what_holds_no_borrow() {
    for declarations in [
        // The value owns the storage.
        "struct Own<E> { mut last: E?; }
         impl Own<E>(Sink<E>) with(disposable<E>()) { mut func put(pos item: E) { self.last = item; } }",
        "struct Lent<E> { cell: &mut Cell<E>; }
         impl Lent<E>(Sink<E>) with(disposable<E>(), self_contained<E>())
         { mut func put(pos item: E) { self.cell.item = item; } }",
        "struct Numbers { cell: &mut Cell<u32>; }
         impl Numbers(Sink<u32>) { mut func put(pos item: u32) { self.cell.item = item; } }",
        // The values stay in the storage behind one borrow.
        "struct Window<T> { items: &mut [T]; }
         impl Window<T>(Copying) with(T: Copyable, disposable<T>())
         { mut func copy_part() { if self.items.length() >= 2 { self.items[0] = self.items[1]; } } }",
        // So they do when the value holds other borrows too.
        "struct Rows<T> { first: &mut [T]; second: &mut [T]; }
         impl Rows<T>(Copying) with(T: Copyable, disposable<T>())
         { mut func copy_part() { if self.first.length() >= 2 { self.first[0] = self.first[1]; } } }",
        "struct Rows<T> { first: &mut [T]; second: &mut [T]; }
         impl &mut Rows<T>(Combine) with(T: Copyable, disposable<T>())
         {
             consume func combine(pos other: Self)
             {
                 if self.first.length() >= 2 { self.first[0] = self.first[1]; }
                 if other.second.length() >= 2 { let moved = other.second[0]; other.second[1] = moved; }
             }
         }",
        // So they do behind a borrow that lies behind another one.
        "struct Outer { inner: &mut Pair; mut label: u32; }
         struct Pair { mut left: (&u32)?; mut right: (&u32)?; }
         impl &mut Outer(Combine) { consume func combine(pos other: Self) { self.inner.left = self.inner.right; } }",
        "struct Links { first: &mut Node; second: &mut Node; }
         impl Links(Copying)
         { mut func copy_part() { let link = self.first.link; let first = &mut self.first.*; first.link = link; } }",
        // The trait shows the borrow that the value gets behind.
        "struct Holder<E> { item: E; }
         trait Attach<E> { func attach(pos cell: &mut Cell<E>, pos holder: Holder<E>); }
         struct Attacher {}
         impl Attacher(Attach<&u32>)
         { func attach(pos cell: &mut Cell<&u32>, pos holder: Holder<&u32>) { cell.item = holder.item; } }",
        // The receiver of a method shows its guarded storage.
        "struct Slot { link: core.memory.Guarded<(&u32)?>; func put(pos link: &u32) { store(&self, link); } }
         func store(pos slot: &Slot, pos link: &u32) {}",
        // This function doesn't implement a trait member, so its callers see its types.
        "struct Holder { node: &mut Node; other: &mut Node; }
         func link(pos holder: Holder) { holder.node.link = &holder.other.value; }",
    ] {
        assert_hidden(declarations, &[]);
    }
}

/// Guarded storage for a borrow, and functions that store one there.
const SLOT: &str = r#"
    struct Slot { link: core.memory.Guarded<(&u32)?>; }

    func put(pos slot: &Slot, pos link: (&u32)?) {}
    func put_from(pos slot: &Slot, pos node: &mut Node) {}
"#;

#[test]
fn a_borrow_inside_one_lent_value_stays_out_of_another_one_that_hides_its_guarded_storage() {
    for (declarations, store) in [
        (
            "impl Slot(Render<Node>) { func render(pos destination: &mut Node) { put(&self, destination.link); } }",
            "put(&self, destination.link)",
        ),
        (
            "impl Slot(Render<Node>) { func render(pos destination: &mut Node) { put_from(&self, destination); } }",
            "put_from(&self, destination)",
        ),
        // A method can store a borrow in the guarded storage of its receiver.
        (
            "struct Shelf { link: core.memory.Guarded<(&u32)?>; func put(pos item: &u32) {} }
             struct Holder { item: &u32; }
             impl Shelf(Render<Holder>) { func render(pos destination: &mut Holder) { self.put(destination.item); } }",
            "self.put(destination.item)",
        ),
        // The value that the borrow comes from can be lent in any way, and the declaration can show its type.
        (
            "trait Watch { func watch(pos node: &Node); }
             impl Slot(Watch) { func watch(pos node: &Node) { put(&self, node.link); } }",
            "put(&self, node.link)",
        ),
        (
            "trait Follow<S> { mut func follow(pos slot: &S); }
             impl Node(Follow<Slot>) { mut func follow(pos slot: &Slot) { put(slot, self.link); } }",
            "put(slot, self.link)",
        ),
        // A callable in the value can store the borrow.
        (
            "struct Handler { action: &func(pos slot: &Slot, pos node: &mut Node); slot: Slot; }
             impl Handler(Render<Node>)
             { func render(pos destination: &mut Node) { self.action.*(&self.slot, destination); } }",
            "self.action.*(&self.slot, destination)",
        ),
        // The guarded storage can lie behind a borrow inside the other value.
        (
            "struct Holder<T> { slot: &T; }
             trait Fill<T> { func fill(pos holder: &mut Holder<T>, pos node: &Node); }
             struct Filler {}
             impl Filler(Fill<Slot>)
             { func fill(pos holder: &mut Holder<Slot>, pos node: &Node) { put(holder.slot, node.link); } }",
            "put(holder.slot, node.link)",
        ),
        // A generic function has the same limit, whichever trait member it stores the borrow with.
        (
            "struct Holder<T> { slot: &T; }
             trait Take<E> { func take(pos item: E); }
             func hand_on<T>(pos holder: &Holder<T>, pos node: &Node) with(T: Take<(&u32)?>)
             { holder.slot.take(node.link); }",
            "holder.slot.take(node.link)",
        ),
    ] {
        assert_hidden(&format!("{SLOT}{declarations}"), &[store]);
    }
}

#[test]
fn generic_code_can_hand_on_a_value_with_borrows_and_one_of_a_hidden_type() {
    for declarations in [
        "impl &V(Render<D>) with(V: Render<D>)
         { func render(pos destination: &mut D) { self.*(Render<D>).render(destination); } }",
        // A function or a struct in between makes no difference.
        "func forward<V, D>(pos value: &V, pos destination: &mut D) with(V: Render<D>)
         { value.*(Render<D>).render(destination); }
         impl &V(Render<D>) with(V: Render<D>)
         { func render(pos destination: &mut D) { forward<V, D>(self, destination); } }",
        "struct Writer<D> { destination: &mut D; mut count: u32; }
         impl Writer<D>
         {
             mut func write<V>(pos value: &V) -> unit with(V: Render<D>)
             { value.*(Render<D>).render(self.destination); }
         }
         impl (A, B)(Render<D>) with(A: Render<D>, B: Render<D>)
         {
             func render(pos destination: &mut D)
             {
                 let mut writer: Writer<D> = { destination = destination, count = 0 };

                 writer.write<A>(&self.0);
                 writer.write<B>(&self.1);
             }
         }",
        // One borrowed value of two is compared with a third.
        "struct Two<V> { first: V; second: V; }
         impl Two<V> { func pick(pos other: &V) -> &V { return other; } }
         impl Two<V>(Equatable<Two<V>>) with(V: Equatable<V>)
         {
             func equals(pos rhs: &Two<V>) -> bool
             {
                 let picked = rhs.pick(&self.first);

                 return picked.* == picked.* && picked.* == self.second;
             }
         }",
        // A call that replaces one borrow stores nothing behind it.
        "struct Holder<T> { mut item: &T; }
         func replace<T>(pos holder: &mut Holder<T>, pos item: &T) { holder.item = item; }
         func last<T>(pos first: &T, pos second: &T) -> Holder<T>
         {
             let mut holder: Holder<T> = { item = first };

             replace<T>(&mut holder, second);

             return holder;
         }",
        // Two values go to one destination, which could store its own borrows behind those that it got.
        "struct Writer<D> { destination: &mut D; }
         impl Writer<D>
         {
             mut func write_entry<K, V>(pos key: &K, pos value: &V) -> unit with(K: Render<D>, V: Render<D>)
             {
                 key.render(&mut self.destination.*);
                 value.render(&mut self.destination.*);
             }
         }",
        // The value brings the borrow itself, or the declaration shows where it can get.
        "impl Slot(Sink<&u32>) { mut func put(pos item: &u32) { app.put(&self, item); } }
         trait Take<E> { func take(pos item: E); }
         impl Slot(Take<&u32>) { func take(pos item: &u32) { put(&self, item); } }",
        "trait Fill { func fill(pos slot: &Slot, pos node: &mut Node); }
         struct Filler {}
         impl Filler(Fill) { func fill(pos slot: &Slot, pos node: &mut Node) { put(slot, node.link); } }",
    ] {
        assert_hidden(&format!("{SLOT}{declarations}"), &[]);
    }
}

#[test]
fn a_caller_can_change_what_a_value_borrowed_before_a_generic_call() {
    const FUNCTIONS: &str = r#"
        impl Slot(Render<Node>) { func render(pos destination: &mut Node) {} }

        func render_both<V, D>(pos value: &V, pos destination: &mut D) with(V: Render<D>)
        {
            value.*(Render<D>).render(destination);
        }

        func apply<V>(pos value: &V, pos node: &mut Node, pos action: &func(pos value: &V, pos node: &mut Node))
        {
            action.*(value, node);
        }

        func store(pos value: &Slot, pos node: &mut Node) { put(value, node.link); }
    "#;

    for (call, conflicts) in [
        ("slot(Render<Node>).render(&mut node);", &[][..]),
        ("render_both<Slot, Node>(&slot, &mut node);", &[]),
        ("let shown: &view Render<Node> = &slot; shown.render(&mut node);", &[]),
        // The callable knows what the type parameter stands for.
        ("apply<Slot>(&slot, &mut node, &store);", &["number"]),
    ] {
        let expected = conflicts
            .iter()
            .map(|text| (DiagnosticKind::CheckingConflictingBorrow, (*text).to_owned()))
            .collect::<Vec<_>>();

        let main = format!(
            "func main()
             {{
                 let mut number: u32 = 1;
                 let slot = Slot {{ link = core.memory.guarded<(&u32)?>(none) }};

                 {{
                     let mut node: Node = {{ link = &number, value = 2 }};

                     {call}
                 }}

                 number = 2;
                 put(&slot, none);
             }}"
        );

        assert_eq!(
            source_errors(&format!("{DECLARATIONS}{SLOT}{FUNCTIONS}{main}")),
            expected,
            "{call}"
        );
    }
}

#[test]
fn the_error_suggests_what_fits_the_types_of_the_value_and_the_storage() {
    for (declarations, note) in [
        (
            "impl &mut Node(Combine) { consume func combine(pos other: Self) { self.link = &other.value; } }",
            DiagnosticNoteKind::StoreCopyOrOwnStorage,
        ),
        (
            "struct Lent<E> { cell: &mut Cell<E>; }
             impl Lent<E>(Sink<E>) with(disposable<E>()) { mut func put(pos item: E) { self.cell.item = item; } }",
            DiagnosticNoteKind::StateSelfContainedOrOwnStorage,
        ),
        // Only an item of an unknown type can take in the borrow.
        (
            "struct Pair<E> { left: &E; right: E; }
             trait Merge<Rhs> { func merge(pos other: Rhs); }
             impl Pair<E>(Copying) with(E: Merge<E>, E: Copyable)
             { mut func copy_part() { self.left(Merge<E>).merge(self.right); } }",
            DiagnosticNoteKind::StateSelfContainedOrOwnStorage,
        ),
    ] {
        let application = compilation(&format!("{DECLARATIONS}{declarations}"));
        let diagnostics = application.check_diagnostics();

        assert_goal_state_diagnostic_kind(diagnostics, DiagnosticKind::CheckingHiddenBorrowStore);

        let notes = diagnostics
            .by_kind(DiagnosticKind::CheckingHiddenBorrowStore)
            .flat_map(|diagnostic| diagnostic.notes())
            .map(|found| found.kind())
            .collect::<Vec<_>>();

        assert_eq!(notes, [note], "{declarations}");
    }
}

#[test]
fn a_generic_call_ties_together_only_what_its_types_show() {
    const FUNCTIONS: &str = r#"
        func combine_both<T>(pos left: T, pos right: T) with(T: Combine) { left(Combine).combine(right); }
        func put_item<E>(pos cell: &mut Cell<E>, pos item: E) with(disposable<E>()) { cell.item = item; }
        func read(pos value: &u32) {}

        impl &mut Node(Combine) { consume func combine(pos other: Self) { self.value = other.value; } }
    "#;

    for (body, expected) in [
        (
            "let mut left: Node = { link = none, value = 1 };
             let mut right: Node = { link = none, value = 2 };

             combine_both<&mut Node>(&mut left, &mut right);
             right.value = 3;

             if let ?value = left.link { read(value); }",
            &[][..],
        ),
        (
            "let mut number: u32 = 1;
             let mut cell: Cell<&u32> = { item = none };

             put_item<&u32>(&mut cell, &number);
             number = 2;

             if let ?value = cell.item { read(value); }",
            &["number"],
        ),
    ] {
        let expected = expected
            .iter()
            .map(|text| (DiagnosticKind::CheckingConflictingBorrow, (*text).to_owned()))
            .collect::<Vec<_>>();

        assert_eq!(
            source_errors(&format!("{DECLARATIONS}{FUNCTIONS} func main() {{ {body} }}")),
            expected,
            "{body}"
        );
    }
}

#[test]
fn a_default_value_that_changes_nothing_stores_no_borrow() {
    for (default, expected) in [
        ("1", &[][..]),
        (
            "keeper.put(item)",
            &[
                DiagnosticKind::CheckingCircularBorrow,
                DiagnosticKind::CheckingStoredLentBorrow,
            ],
        ),
    ] {
        let source = format!(
            "module app;

            trait Keeper {{ type Item; mut func put(pos item: Item) -> i32; }}

            func keep<K>(pos keeper: &mut K, pos item: K(Keeper).Item, count: i32 = {default}) -> i32
                with(K: Keeper, K(Keeper).Item: Copyable)
            {{
                return count;
            }}

            func call<K>(pos keeper: &mut K, pos item: K(Keeper).Item) -> i32
                with(K: Keeper, K(Keeper).Item: Copyable)
            {{
                return keep(keeper, item);
            }}"
        );

        let kinds = source_errors(&source).into_iter().map(|(kind, _)| kind).collect::<Vec<_>>();

        assert_eq!(kinds, expected, "{default}");
    }

    let borrowed = "module app;

        func keep<D, V>(pos destination: &mut D, pos value: &V, count: i32 = 1) -> i32 { return count; }
        func call<D, V>(pos destination: &mut D, pos value: &V) -> i32 { return keep(destination, value); }";

    assert_eq!(source_errors(borrowed), []);
}

#[test]
fn a_default_value_stores_a_borrow_through_an_earlier_argument() {
    let read_later = |setup: &str, call: &str, slot: &str| {
        format!(
            "func read() -> u32
            {{
                let mut {setup};

                {{
                    let local: u32 = 2;

                    _ = {call};
                }}

                if let ?value = {slot} {{ return value.*; }}

                return 0;
            }}"
        )
    };

    let slot = "slot: (&u32)? = none";

    let same_scope = "func read() -> u32
        {
            let local: u32 = 2;
            let mut slot: (&u32)? = none;

            _ = keep(&mut slot, &local);

            if let ?value = slot { return value.*; }

            return 0;
        }";

    // The callee itself promises to store nothing, so only the default can.
    for (caller, expected) in [
        (
            read_later(slot, "keep(&mut slot, &local)", "slot"),
            &[DiagnosticKind::CheckingEscapingStorageDependency][..],
        ),
        (
            read_later(slot, "keep_part(&mut slot, Lent { value = &local })", "slot"),
            &[DiagnosticKind::CheckingEscapingStorageDependency],
        ),
        (
            read_later("holder: Holder = { slot = none }", "holder.keep(&local)", "holder.slot"),
            &[DiagnosticKind::CheckingEscapingStorageDependency],
        ),
        (
            read_later(slot, "tool.keep(&mut slot, &local)", "slot").replace("read()", "read(pos tool: &view Tool)"),
            &[DiagnosticKind::CheckingEscapingStorageDependency],
        ),
        (same_scope.to_owned(), &[]),
    ] {
        let source = format!(
            "module app;

            struct Holder {{ mut slot: (&u32)?; }}
            struct Lent {{ value: &u32; }}

            trait Tool
            {{
                func keep(pos slot: &mut (&u32)?, pos value: &u32, count: i32 = {{ slot.* = value; yield 1; }}) -> i32
                    executes(pure);
            }}

            func keep(pos slot: &mut (&u32)?, pos value: &u32, count: i32 = {{ slot.* = value; yield 1; }}) -> i32
                executes(pure)
            {{
                return count;
            }}

            func keep_part(pos slot: &mut (&u32)?, pos lent: Lent, count: i32 = {{ slot.* = lent.value; yield 1; }}) -> i32
                executes(pure)
            {{
                return count;
            }}

            impl Holder
            {{
                mut func keep(pos value: &u32, count: i32 = {{ self.slot = value; yield 1; }}) -> i32
                    executes(pure)
                {{
                    return count;
                }}
            }}

            {caller}"
        );

        let kinds = source_errors(&source).into_iter().map(|(kind, _)| kind).collect::<Vec<_>>();

        assert_eq!(kinds, expected, "{caller}");
    }
}
