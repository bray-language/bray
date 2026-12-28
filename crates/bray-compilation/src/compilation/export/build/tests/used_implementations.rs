use bray_diagnostics::{DiagnosticKind, SeverityKind};
use bray_messages::DiagnosticRenderer;

use super::fixtures::{compilation, execution_consumer};
use crate::Compilation;

const API: &str = r#"
    module shapes
    {
        struct Circle {}

        trait Area { func area() -> i32; }

        impl CircleArea = Circle(Area) { func area() -> i32 { return 1; } }

        func circle() -> Circle { return {}; }
    }

    module shapes.names
    {
        using shapes;

        trait Named { func name() -> i32; }

        // This implementation has no name of its own.
        impl shapes.Circle(Named) { func name() -> i32 { return 2; } }
    }

    internal module shapes.hidden
    {
        using shapes;

        trait Hidden { func hidden() -> i32; }

        impl CircleHidden = shapes.Circle(Hidden) { func hidden() -> i32 { return 3; } }
    }

    module facade
    {
        using shapes;

        export shapes.CircleArea;
    }

    module plain
    {
        func one() -> i32 { return 1; }
    }
"#;

/// Checks a function body in another package than [`API`] that names nothing of its modules except the function `circle`.
fn consumer(usings: &str, items: &str, body: &str) -> Compilation {
    let provider = compilation(API);

    assert!(!provider.check_diagnostics().has_errors(), "{:?}", provider.check_diagnostics());

    let source = format!(
        "module app;
        using example.package.shapes.circle;
        {usings}
        {items}
        func f() {{ let circle = example.package.shapes.circle(); {body} }}"
    );

    execution_consumer(&provider, &source)
}

fn messages(compilation: &Compilation, severity: SeverityKind) -> Vec<(DiagnosticKind, String)> {
    compilation
        .check_diagnostics()
        .iter()
        .filter(|diagnostic| diagnostic.severity() == severity)
        .map(|diagnostic| {
            let message = DiagnosticRenderer::english().render(diagnostic).message().to_owned();

            (diagnostic.kind(), message)
        })
        .collect()
}

#[test]
fn a_using_brings_in_the_implementations_that_its_path_covers() {
    let area = "_ = circle.area();";
    let name = "_ = circle.name();";
    let hidden = "_ = circle.hidden();";

    for (using, body, is_brought_in) in [
        ("example.package.shapes", area, true),
        ("example.package.shapes.CircleArea", area, true),
        ("example.package.facade", area, true),
        ("example.package.facade.CircleArea", area, true),
        ("example.package", area, true),
        ("example.package.shapes.Circle", area, false),
        ("example.package.shapes.Area", area, false),
        ("example.package.shapes.names", area, false),
        ("example.package.plain", area, false),
        // A module covers its descendants.
        ("example.package.shapes", name, true),
        ("example.package.shapes.names", name, true),
        ("example.package.facade", name, false),
        ("example.package.shapes", hidden, false),
        ("internal example.package.shapes", hidden, true),
        ("internal example.package.shapes.hidden", hidden, true),
    ] {
        let errors = messages(&consumer(&format!("using {using};"), "", body), SeverityKind::Error);

        assert_eq!(errors.is_empty(), is_brought_in, "{using}: {body}: {errors:?}");
    }
}

#[test]
fn a_re_export_of_this_package_counts_for_a_using_of_its_module() {
    let provider = compilation(API);

    let consumer = execution_consumer(
        &provider,
        "module app.facade { using example.package.shapes.names; export example.package.shapes.names; }
        module app
        {
            using app.facade;
            using example.package.shapes.circle;
            func f() -> i32 { return example.package.shapes.circle().name(); }
        }",
    );

    assert_eq!(messages(&consumer, SeverityKind::Error), []);
}

#[test]
fn two_implementations_that_are_brought_in_conflict_until_a_path_is_narrower() {
    let own = "impl OwnArea = example.package.shapes.Circle(example.package.shapes.Area)
        { func area() -> i32 { return 2; } }";

    let names = "using example.package.shapes.Circle; using example.package.shapes.Area;";
    let body = "_ = circle.area();";

    assert_eq!(messages(&consumer(names, own, body), SeverityKind::Error), []);

    let errors = messages(&consumer("using example.package.shapes;", own, body), SeverityKind::Error);

    let overlapping = errors
        .iter()
        .filter(|(kind, _)| *kind == DiagnosticKind::CheckingOverlappingImplementation)
        .count();

    // One error is at the `using` declaration and one at the implementation of this package.
    assert_eq!(overlapping, 2, "{errors:?}");
}

#[test]
fn a_using_that_brings_in_implementations_is_unused_only_when_another_one_brings_them_in() {
    let unused = |usings: &str| {
        let consumer = consumer(usings, "", "_ = circle;");

        assert_eq!(messages(&consumer, SeverityKind::Error), [], "{usings}");

        messages(&consumer, SeverityKind::Warning)
            .into_iter()
            .map(|(kind, message)| {
                assert_eq!(kind, DiagnosticKind::BindingUnusedUsing);

                message
            })
            .collect::<Vec<_>>()
    };

    let shapes = "using example.package.shapes;";
    let area = "using example.package.shapes.CircleArea;";

    assert_eq!(unused(shapes), Vec::<String>::new());
    assert_eq!(unused(area), Vec::<String>::new());

    assert_eq!(
        unused(&format!("{area} {shapes}")),
        ["using declaration for 'example.package.shapes.CircleArea' is unused"]
    );

    assert_eq!(
        unused(&format!("{shapes} using example.package.plain;")),
        ["using declaration for 'example.package.plain' is unused"]
    );
}
