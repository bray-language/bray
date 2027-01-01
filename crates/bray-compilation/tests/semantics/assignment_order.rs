use bray_diagnostics::DiagnosticKind;

use super::support::fixtures::assert_source_errors;

const DECLARATIONS: &str = r#"
    module app;

    @parts(Copyable)
    struct Point { mut x: u32; mut y: u32; }

    impl PointSum = Point(Add<Point>)
    {
        type Output = Point;

        func add(pos rhs: &Point) -> Point { return { x = self.x + rhs.x, y = self.y + rhs.y }; }
    }

    // A value that owns something and can't be copied.
    struct Amount { mut units: u32; destruct() {} }

    impl AmountSum = Amount(Add<Amount>)
    {
        type Output = Amount;

        func add(pos rhs: &Amount) -> Amount { return { units = self.units + rhs.units }; }
    }

    struct Row { mut cells: [u32; 2]; }

    struct Items<T>
    {
        mut first: T;
        mut count: u32;

        mut func clear() { self.count = 0; }
        mut func clear_and_count() -> u32 { self.count = 0; return 1; }
    }

    impl ItemsIndex = Items<T>(ElementIndex<usize>)
    {
        type Output = T;

        func index(pos selector: &usize) -> &T { return &self.first; }
    }

    impl ItemsMutableIndex = Items<T>(MutableElementIndex<usize>)
    {
        type Output = T;

        mut func index(pos selector: &usize) -> &mut T { return &mut self.first; }
    }

    func at<T>(pos items: &mut Items<T>) -> &mut T { return &mut items.first; }
"#;

fn assert_bodies(bodies: &[(&str, &str)], expected: &[(DiagnosticKind, &str)]) {
    for (items, body) in bodies {
        let source = format!("{DECLARATIONS} func subject(pos items: &mut Items<{items}>) {{ {body} }}");

        assert_source_errors(&source, expected, body);
    }
}

#[test]
fn the_right_side_can_use_the_collection_that_holds_the_destination() {
    assert_bodies(
        &[
            ("u32", "items[1] = items[0];"),
            ("u32", "items[1] += items[0];"),
            ("u32", "items[1] = { items.clear(); yield 7; };"),
            ("u32", "items[1] = items.clear_and_count();"),
            ("u32", "items[1] += items.clear_and_count();"),
            ("u32", "at<u32>(items).* = { items.clear(); yield 7; };"),
            ("u32?", "if let ?x = items[0] { items[1] = x + 1; }"),
            ("Point", "items[1].x = { items.clear(); yield 7; };"),
            ("Point", "items[1] += items[0];"),
            ("Amount", "items[1] = items[0] + items[1];"),
        ],
        &[],
    );
}

#[test]
fn a_destination_that_the_right_side_invalidates_is_rejected() {
    assert_bodies(
        &[
            ("u32", "let place = &mut items[1]; place.* = { items.clear(); yield 7; };"),
            ("u32", "let place = &mut items[1]; place.* += { items.clear(); yield 7; };"),
            (
                "u32",
                "let place = &mut items[1]; let inner = &mut place.*; inner.* = { items.clear(); yield 7; };",
            ),
        ],
        &[(DiagnosticKind::CheckingConflictingBorrow, "items")],
    );
}

#[test]
fn an_operator_that_borrows_its_right_operand_keeps_the_collection_borrowed() {
    assert_bodies(
        &[("Amount", "items[1] += items[0];")],
        &[(DiagnosticKind::CheckingConflictingBorrow, "items")],
    );
}

#[test]
fn an_index_that_changes_the_collection_around_it_is_rejected() {
    assert_bodies(
        &[
            ("box Row", "_ = items[0].cells[{ items.clear(); yield 0; }];"),
            ("box Row", "items[0].cells[{ items.clear(); yield 0; }] = 5;"),
            ("[u32; 2]", "_ = items[0][{ items.clear(); yield 0; }];"),
        ],
        &[(DiagnosticKind::CheckingConflictingBorrow, "items")],
    );
}
