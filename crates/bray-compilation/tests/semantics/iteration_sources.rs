use bray_diagnostics::{DiagnosticKind, DiagnosticNoteKind};
use bray_testing::{assert_goal_state_diagnostic_kind, assert_goal_state_diagnostic_outcome};

use crate::test_support::compilation;

const DECLARATIONS: &str = "module app;

    struct Item {}

    struct Holder
    {
        items: [Item; 2];
        rows: [[Item; 2]; 2];

        func borrowed() -> &[Item]
        {
            return &self.items[..];
        }
    }

    func make() -> [Item; 2] { return [Item {}, Item {}]; }

    func look(pos item: &Item) {}

    func take(pos item: Item) {}
    ";

fn assert_outcome(body: &str, expected: Option<DiagnosticKind>) {
    let source = format!("{DECLARATIONS} func run(pos holder: Holder) {{ {body} }}");

    assert_goal_state_diagnostic_outcome(compilation(&source).check_diagnostics(), expected, &source);
}

#[test]
fn a_loop_consumes_a_source_that_no_access_path_names() {
    for source in [
        "make()",
        "(make())",
        "[Item {}, Item {}]",
        "({ yield make(); })",
        "(if true { yield make(); } else { yield make(); })",
        "move holder.items",
        "move make()",
    ] {
        assert_outcome(&format!("for item in {source} {{ take(item); }}"), None);
    }

    assert_outcome("let taken: [Item; 2] = [each item in make() { yield item; }];", None);

    // The value of a borrow expression is a borrow, so the loop consumes only that.
    for source in ["holder.borrowed()", "&holder.items", "holder.borrowed().*"] {
        assert_outcome(&format!("for item in {source} {{ look(item); }} look(&holder.items[0]);"), None);
    }
}

#[test]
fn a_loop_borrows_a_source_that_an_access_path_names() {
    for source in [
        "holder.items",
        "(holder.items)",
        "holder.rows[1]",
        "holder.items[..1]",
        "holder.borrowed().*",
    ] {
        assert_outcome(&format!("for item in {source} {{ look(item); }} look(&holder.items[0]);"), None);

        assert_outcome(
            &format!("for item in {source} {{ take(item); }}"),
            Some(DiagnosticKind::CheckingIncompatibleExpressionType),
        );
    }

    assert_outcome("for item in mut make() { let changed: &mut Item = item; _ = changed; }", None);
}

#[test]
fn a_source_that_no_loop_can_take_points_to_what_is_missing() {
    const COUNTER: &str = "module app;

        struct Counter { mut value: i32; }

        impl Counter(Iterator)
        {
            type Element = i32;

            mut func next() -> i32? { return none; }
        }
        ";

    const ITERABLE: &str = "impl Counter(Iterable)
        {
            type Element = i32;
            type Cursor = Counter;

            consume func iterate() -> Counter { return self; }
        }
        ";

    for (iterable, source, help) in [
        ("", "counter", DiagnosticNoteKind::MakeIteratorIterable),
        ("", "mut counter", DiagnosticNoteKind::MakeIteratorIterable),
        ("", "move counter", DiagnosticNoteKind::MakeIteratorIterable),
        (ITERABLE, "counter", DiagnosticNoteKind::MoveIterationSource),
        (ITERABLE, "mut counter", DiagnosticNoteKind::MoveIterationSource),
        ("", "number", DiagnosticNoteKind::ImplementTraitOfView),
    ] {
        let source_text = format!(
            "{COUNTER} {iterable} func run() {{
                let number = 1;
                let mut counter: Counter = {{ value = 0 }};

                _ = number;
                counter.value = 1;

                for value in {source} {{ _ = value; }}
            }}"
        );

        let compilation = compilation(&source_text);
        let diagnostics = compilation.check_diagnostics();

        assert_goal_state_diagnostic_kind(diagnostics, DiagnosticKind::CheckingUniterableSource);

        let [diagnostic] = diagnostics.errors().collect::<Vec<_>>()[..] else {
            panic!("{source}: {diagnostics:#?}");
        };

        let notes = diagnostic.notes().iter().map(|note| note.kind()).collect::<Vec<_>>();
        let span = diagnostic.primary_span().expect("the error has a place");
        let place = compilation.text_span(span).range().slice_str(&source_text);
        let name = source.rsplit(' ').next();

        assert_eq!(notes, [help], "{source}");
        assert_eq!(place, name, "{source}");
    }
}

#[test]
fn a_type_that_only_a_borrow_can_iterate_has_to_be_stored_first() {
    let declarations = "module app;

        struct Bits {}

        impl &Bits(Iterable)
        {
            type Element = i32;
            type Cursor = Range<i32>;

            consume func iterate() -> Range<i32> { return 0..2; }
        }

        func bits() -> Bits { return Bits {}; }
        ";

    let stored = format!("{declarations} func run() {{ let stored = bits(); for bit in stored {{ _ = bit; }} }}");

    assert_goal_state_diagnostic_outcome(compilation(&stored).check_diagnostics(), None, &stored);

    let compilation = compilation(&format!("{declarations} func run() {{ for bit in bits() {{ _ = bit; }} }}"));
    let diagnostics = compilation.check_diagnostics();

    assert_goal_state_diagnostic_kind(diagnostics, DiagnosticKind::CheckingUniterableSource);

    assert!(
        diagnostics
            .iter()
            .flat_map(|diagnostic| diagnostic.notes())
            .any(|note| note.kind() == DiagnosticNoteKind::StoreValueBeforeLoop),
        "{diagnostics:?}"
    );
}
