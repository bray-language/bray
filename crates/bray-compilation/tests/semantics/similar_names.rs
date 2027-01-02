//! What the error about a name that isn't found says about names that exist.

use bray_diagnostics::DiagnosticKind;
use bray_messages::{DiagnosticRenderer, RenderedDiagnosticNoteKind};

use crate::test_support::compilation;

const DECLARATIONS: &str = r#"
    module app.shapes
    {
        struct Circle { radius: i32; }

        func surface(pos circle: &Circle) -> i32 { return circle.radius; }
    }

    module app
    {
        using app.shapes;

        trait Sized { func pixel_count() -> i32; }

        struct Queue
        {
            length: i32;

            mut func pop_first() -> i32 { return self.length; }
        }

        impl Measured = Queue(Sized) { func pixel_count() -> i32 { return self.length; } }

"#;

/// Returns the help of each error in `declarations`, which all are about names that aren't found.
fn help(declarations: &str) -> Vec<String> {
    help_in(&format!("{DECLARATIONS}{declarations}\n    }}"))
}

/// Returns the help of each error in `source`, which all are about names that aren't found.
fn help_in(source: &str) -> Vec<String> {
    notes_in(source)
        .into_iter()
        .filter(|(kind, _)| *kind == RenderedDiagnosticNoteKind::Help)
        .map(|(_, help)| help)
        .collect()
}

/// Returns what each error in `source` adds to its message. All errors are about names that aren't found.
fn notes_in(source: &str) -> Vec<(RenderedDiagnosticNoteKind, String)> {
    let compilation = compilation(source);
    let mut notes = Vec::new();

    for error in compilation.check_diagnostics().errors() {
        assert_eq!(error.kind(), DiagnosticKind::BindingUnresolvedName, "{source}");

        notes.extend(
            DiagnosticRenderer::english()
                .render(error)
                .notes()
                .iter()
                .map(|note| (note.rendered_kind(), note.message().to_owned())),
        );
    }

    notes
}

#[test]
fn the_error_names_a_similar_name_that_the_place_can_use() {
    for (declarations, similar) in [
        ("func test(pos queue: &mut Queue) { queue.pop(); }", "pop_first"),
        ("func test(pos queue: &Queue) -> i32 { return queue.lenght; }", "length"),
        (
            "func test(pos queue: &Queue) -> i32 { return queue.pixel_cuont(); }",
            "pixel_count",
        ),
        (
            "func test(pos circle: &app.shapes.Circle) -> i32 { return app.shapes.surfaces(circle); }",
            "surface",
        ),
        ("func test(pos circle: &app.shapes.circle) {}", "Circle"),
        ("func test() -> i32 { let distance = 1; return distnace; }", "distance"),
        ("func test(distance: i32) -> i32 { return distnace; }", "distance"),
        ("func test(pos queue: &Queues) {}", "Queue"),
        ("impl Queued { func size() -> i32 { return self.length; } }", "Queue"),
        ("func helper() {} func test() { helpr(); }", "helper"),
        (
            "func test(pos circle: &app.shapes.Circle) -> i32 { return Surfaces(circle); }",
            "app.shapes.surface",
        ),
    ] {
        assert_eq!(
            help(declarations),
            [format!("A similar name exists: '{similar}'.")],
            "{declarations}"
        );
    }
}

#[test]
fn the_error_shows_what_bray_calls_a_member_of_other_languages() {
    const LINE: &str = "
        struct Line
        {
            mut func push() {}
            mut func push_first() {}
            func length() -> i32 { return 1; }
        }
    ";

    for (call, member) in [
        ("line.add();", "push"),
        ("line.push_back();", "push"),
        ("line.push_front();", "push_first"),
        ("line.pushFront();", "push_first"),
        ("line.size();", "length"),
    ] {
        let declarations = format!("{LINE} func test(pos line: &mut Line) {{ {call} }}");

        assert_eq!(help(&declarations), [format!("Bray writes this as '{member}'.")], "{call}");
    }

    assert_eq!(
        help(&format!("{LINE} func test() {{ let line = Line.new(); }}")),
        ["Leave out `new`. Write `Dog(3)` to call a constructor or `Dog { age = 3 }` to give the fields."]
    );
}

#[test]
fn the_error_shows_the_full_path_of_a_name_in_an_available_module() {
    for (declarations, path) in [
        (
            "func test(pos circle: &app.shapes.Circle) -> i32 { return surface(circle); }",
            "app.shapes.surface",
        ),
        ("func test(pos circle: &Circle) {}", "app.shapes.Circle"),
    ] {
        assert_eq!(
            help(declarations),
            [format!(
                "Write '{path}'. Names of another module keep their full path, also after its `using` declaration."
            )],
            "{declarations}"
        );
    }
}

#[test]
fn the_error_shows_the_full_path_of_a_name_that_a_using_names_itself() {
    let source = r"
        module app.shapes
        {
            func surface(pos radius: i32) -> i32 { return radius; }
            func volume(pos radius: i32) -> i32 { return radius; }
        }

        module app
        {
            using app.shapes.surface;

            func test() -> i32 { return surface(1); }

            func other() -> i32 { return volume(app.shapes.surface(1)); }
        }
    ";

    assert_eq!(
        help_in(source),
        [
            "Write 'app.shapes.surface'. Names of another module keep their full path, also after its `using` declaration."
        ]
    );
}

#[test]
fn the_error_names_the_union_of_a_variant_that_nothing_expects() {
    const UNIONS: &str = "
        module app.events
        {
            using app;

            union Event { Key(pos key: char); Click(x: i32); Quit; }
        }

        module app
        {
            using app.events;

            union Answer { Yes; No; }
            struct YesMarker { value: i32; }
    ";

    let written = |variant: &str| {
        format!(
            "Write '{variant}'. A variant can stand without its union only where the type around it already says which union it is."
        )
    };

    for (statement, variants) in [
        ("let answer = Yes;", vec!["Answer.Yes"]),
        (
            "let events = [Key('a'), Quit];",
            vec!["app.events.Event.Key", "app.events.Event.Quit"],
        ),
        ("let number: i32 = No;", vec!["Answer.No"]),
    ] {
        let source = format!("{UNIONS} func test() {{ {statement} }} }}");

        assert_eq!(
            help_in(&source),
            variants.into_iter().map(written).collect::<Vec<_>>(),
            "{statement}"
        );
    }
}

#[test]
fn the_error_has_no_help_when_nothing_is_similar() {
    for declarations in [
        "func test(pos queue: &Queue) { queue.reverse(); }",
        "func test() -> i32 { let distance = 1; _ = distance; return elephant; }",
        // The name of an implementation is of no use here.
        "func test() { measured(); }",
        // A function is no type.
        "func surfaces() {} func test(pos circle: &app.shapes.surfaces, pos other: &surface_) {}",
        // The local starts after the place that uses it.
        "func test() -> i32 { let first = distnace; let distance = 1; return first + distance; }",
    ] {
        assert_eq!(help(declarations), [""; 0], "{declarations}");
    }
}

#[test]
fn a_missing_member_is_reported_with_the_type_of_its_value() {
    for (function, named) in [
        (
            "func test(pos queue: &Queue) -> i32 { return queue.weight; }",
            "'queue' has the type &app.Queue",
        ),
        (
            "func test(pos queues: [Queue; 2]) -> i32 { return queues[1].weight(); }",
            "'queues[1]' has the type app.Queue",
        ),
    ] {
        let source = format!("{DECLARATIONS}{function}\n    }}");

        assert_eq!(
            notes_in(&source),
            [(RenderedDiagnosticNoteKind::Note, named.to_owned())],
            "{function}"
        );
    }
}

#[test]
fn a_member_of_a_type_parameter_needs_a_trait() {
    const MEMBERS: &str =
        "T stands for many types, so a value of it only has the members that a `with(...)` clause promises. ";

    for (body, note) in [
        (
            "return value.size();",
            "Ask for a trait that has this member, as in `with(T: Trait)`.",
        ),
        ("return value.pixel_count();", "This trait has the member: 'app.Sized'"),
    ] {
        let source = format!("{DECLARATIONS}func test<T>(pos value: &T) -> i32 {{ {body} }}\n    }}");

        assert_eq!(
            notes_in(&source),
            [
                (RenderedDiagnosticNoteKind::Note, "'value' has the type &T".to_owned()),
                (RenderedDiagnosticNoteKind::Note, format!("{MEMBERS}{note}")),
            ],
            "{body}"
        );
    }
}

#[test]
fn the_error_says_that_a_nullable_may_hold_nothing() {
    for function in [
        "func test(pos queue: Queue?) -> i32 { return queue.length; }",
        "func test(pos queue: &Queue?) -> i32 { return queue.length; }",
        "func test(pos queue: (&Queue)?) -> i32 { return queue.length; }",
        "func test(pos queue: Queue?) -> i32 { return queue.pixel_count(); }",
        // An implementation for every type matches a nullable too, but it isn't what the program means.
        concat!(
            "trait Holder<Value> { func length() -> i32; } ",
            "impl AnyHolder = Subject(Holder<Value>) { func length() -> i32 { return 1; } } ",
            "func test(pos queue: Queue?) -> i32 { return queue.length; }",
        ),
        concat!(
            "trait Wide {} ",
            "trait Long { func length() -> i32; } ",
            "impl AnyLong = Subject(Long) with(Subject: Wide) { func length() -> i32 { return 1; } } ",
            "func test(pos queue: Queue?) -> i32 { return queue.length; }",
        ),
    ] {
        let source = format!("{DECLARATIONS}{function}\n    }}");

        assert_eq!(
            help_in(&source),
            [concat!(
                "'queue' may hold nothing. Take its value out first, as in `if let ?value = …`, or write `?.` instead ",
                "of `.` to get nothing where it holds nothing."
            )],
            "{function}"
        );
    }

    let corrected = [
        "func test(pos queue: Queue?) -> i32 { if let ?value = queue { return value.length; } return 0; }",
        "func test(pos queue: Queue?) -> i32? { return queue?.length; }",
    ]
    .map(|function| format!("{DECLARATIONS}{function}\n    }}"));

    for source in corrected {
        assert!(!compilation(&source).check_diagnostics().has_errors(), "{source}");
    }
}

#[test]
fn a_word_of_another_language_is_shown_as_bray_writes_it() {
    for (declarations, spelling) in [
        ("func test() -> Queue? { return null; }", "none"),
        ("func test(pos count: int) {}", "i32"),
        ("func test(pos ratio: double) {}", "r64"),
        ("func test(pos text: String) {}", "string"),
        (
            "struct Counter { count: i32; func current() -> i32 { return this.count; } }",
            "self",
        ),
    ] {
        assert_eq!(
            help(declarations),
            [format!("Bray writes this as '{spelling}'.")],
            "{declarations}"
        );
    }

    // A member with such a name is missing like every other member, and a declaration can have such a name.
    assert!(help("func test(pos queue: &Queue) -> i32 { return queue.null; }").is_empty());
    assert!(help("func test(pos null: i32) -> i32 { return null; }").is_empty());
}

#[test]
fn a_nullable_value_needs_no_some() {
    let source = format!("{DECLARATIONS}func test() -> i32? {{ return Some(1); }}\n    }}");

    assert_eq!(
        help_in(&source),
        ["A nullable holds the value itself or `none`. Write the value alone, as in `return 1;`."]
    );
}

#[test]
fn a_statement_that_assigns_an_unknown_name_can_mean_a_new_variable() {
    let new_variable = ["Write `let` before the name of a new variable, as in `let count = 0;`."];

    for body in ["total = 5;", "{ total = 5; }", "if true {} total = 5;"] {
        assert_eq!(help(&format!("func test() {{ {body} }}")), new_variable, "{body}");
    }

    for body in ["total == 5;", "total += 5;", "let other = total;"] {
        assert!(
            !help(&format!("func test() {{ {body} }}")).contains(&new_variable[0].to_owned()),
            "{body}"
        );
    }

    assert_eq!(
        help("func test() { let mut count = 1; cuont = count; }"),
        ["A similar name exists: 'count'."]
    );
}

#[test]
fn a_missing_method_does_not_mean_the_trait_of_an_operator() {
    let notes = notes_in(&format!(
        "{DECLARATIONS}
        trait Small {{}}

        struct Total<Value> {{ value: Value; }}

        impl TotalSum = Total<Value>(Add<Total<Value>>) with(Value: Small)
        {{
            type Output = i32;

            func add(pos rhs: &Total<Value>) -> i32 {{ return 1; }}
        }}

        func test(pos total: &mut Total<i32>) {{ total.add(1); }}
    }}"
    ));

    assert_eq!(notes.len(), 1, "{notes:?}");
    assert_eq!(notes[0].0, RenderedDiagnosticNoteKind::Note, "{notes:?}");
}
