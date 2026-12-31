//! What the error about a name that isn't found says about names that exist.

use bray_diagnostics::DiagnosticKind;
use bray_messages::DiagnosticRenderer;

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
    let compilation = compilation(source);
    let mut help = Vec::new();

    for error in compilation.check_diagnostics().errors() {
        assert_eq!(error.kind(), DiagnosticKind::BindingUnresolvedName, "{source}");

        help.extend(
            DiagnosticRenderer::english()
                .render(error)
                .notes()
                .iter()
                .map(|note| note.message().to_owned()),
        );
    }

    help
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
