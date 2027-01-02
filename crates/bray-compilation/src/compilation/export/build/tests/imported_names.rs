//! How an error names what belongs to another package.

use bray_messages::DiagnosticRenderer;

use super::fixtures::{compilation, execution_consumer};

const LIBRARY: &str = "
    module api;

    struct Shelf<T>
    {
        item: T?;

        construct() -> Self { return { item = none }; }
        construct holding(pos item: T) -> Self { return { item = item }; }
    }

    struct Row<const LENGTH: usize> { items: [u8; LENGTH]; }

    func nothing<Item>() -> Item? { return none; }
    func row<const COUNT: usize>() -> Row<COUNT> { return { items = [0; COUNT] }; }
";

/// Returns the message of the only error that a body gets, which uses the library.
fn message(body: &str) -> String {
    let consumer = execution_consumer(
        &compilation(LIBRARY),
        &format!("module app; using example.package.api; func test() {{ {body} }}"),
    );

    let [error] = consumer.check_diagnostics().errors().collect::<Vec<_>>()[..] else {
        panic!("{body}: {:#?}", consumer.check_diagnostics());
    };

    DiagnosticRenderer::english().render(error).message().to_owned()
}

#[test]
fn an_error_names_the_generic_parameter_of_another_package() {
    for (body, parameter) in [
        ("_ = example.package.api.Shelf();", "T"),
        ("_ = example.package.api.nothing();", "Item"),
        ("_ = example.package.api.row();", "COUNT"),
    ] {
        assert_eq!(
            message(body),
            format!("the arguments of this call don't decide the generic parameter '{parameter}'"),
            "{body}"
        );
    }
}

#[test]
fn an_error_names_the_constructor_of_another_package_after_its_type() {
    for (body, described) in [
        (
            "_ = example.package.api.Shelf<i32>(1);",
            "constructor of example.package.api.Shelf with signature () -> example.package.api.Shelf<i32>",
        ),
        (
            "_ = example.package.api.Shelf(1);",
            "constructor of example.package.api.Shelf with signature () -> example.package.api.Shelf<T>",
        ),
        (
            "_ = example.package.api.Shelf<i32>.holding(1, 2);",
            "example.package.api.Shelf.holding with signature (i32) -> example.package.api.Shelf<i32>",
        ),
    ] {
        let message = message(body);

        assert!(message.contains(described), "{body}: {message}");
    }
}
