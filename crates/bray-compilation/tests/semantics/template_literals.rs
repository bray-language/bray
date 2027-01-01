//! What a template literal takes in, and what its errors say.

use bray_compilation::{Compilation, CompilationRequest};
use bray_diagnostics::DiagnosticKind::{
    self, BindingUnresolvedName, CheckingConflictingBorrow, CheckingEscapingStorageDependency,
    CheckingIncompatibleExpressionType, CheckingTypeLacksTrait,
};
use bray_diagnostics::{Diagnostic, DiagnosticNoteKind, SeverityKind};
use bray_source::SourceId;
use bray_symbols::PackageIdentity;

use crate::test_support::source_inputs;

/// The declarations of the standard library that templates build on, reduced to what these tests need.
const FORMAT: &str = r#"
module std.format;

trait Sink
{
    type Failure;

    mut func write(pos source: &[u8]) -> Result<unit, Failure>;

    mut func write_text(pos text: &string) -> Result<unit, Failure>
    {
        return self.write(text.as_bytes());
    }
}

struct TextSink
{
    construct(capacity: usize) -> Self { return {}; }

    func to_string() -> string { return ""; }
}

impl TextSinkFormatting = TextSink(Sink)
{
    type Failure = never;

    mut func write(pos source: &[u8]) -> Result<unit, never>
    {
        return Ok(unit);
    }
}

impl I32Format = i32(Format<Destination>)
    with(Destination: Sink)
{
    func format(pos destination: &mut Destination, pos options: &Options) -> Result<unit, Destination(Sink).Failure>
    {
        return Ok(unit);
    }
}

impl StringFormat = string(Format<Destination>)
    with(Destination: Sink)
{
    func format(pos destination: &mut Destination, pos options: &Options) -> Result<unit, Destination(Sink).Failure>
    {
        return destination.write(self.as_bytes());
    }
}
"#;

const STRING: &str = r#"
module std.string;

impl string
{
    func is_empty() -> bool { panic("only checked"); }

    func as_bytes() -> &[u8] { panic("only checked"); }
}
"#;

/// Checks `body` as the body of a function and returns its errors with the text that each one points at.
fn errors(body: &str) -> Vec<(DiagnosticKind, String, Diagnostic)> {
    let source = format!(
        r"
        module app;

        struct Point {{ mut x: i32; }}

        struct Hidden {{}}

        static SHARED: i32 = 3;

        func number() -> i32 {{ return 1; }}

        func take(pos text: string) {{}}

        func read(pos text: &string) {{}}

        func run(mut pos name: string, mut pos point: Point)
        {{
            {body}
        }}"
    );

    // Nothing in these parts of the library needs a trusted module.
    let library = [
        repository_text!("standard-library/std/src/format/options.bray"),
        repository_text!("standard-library/std/src/format/argument.bray"),
        repository_text!("standard-library/std/src/format/template.bray"),
        FORMAT,
        STRING,
    ]
    .map(|text| text.replace("trusted module", "module"));

    let sources = library.iter().chain([&source]).map(String::as_str).collect::<Vec<_>>();
    let tested = SourceId::new(u32::try_from(library.len()).expect("the library has few sources"));

    let request = CompilationRequest::new(
        PackageIdentity::try_new("std").expect("the name of the package is valid"),
        source_inputs(&sources),
    )
    .with_standard_library_source_authority()
    .with_dependency_interfaces([crate::core_library::core_library_dependency(
        &bray_compilation::SelectedTarget::baseline(),
    )]);

    let compilation = Compilation::load(request);

    compilation
        .check_diagnostics()
        .iter()
        .filter(|diagnostic| diagnostic.severity() == SeverityKind::Error)
        .map(|diagnostic| {
            let span = diagnostic.primary_span().expect("an error has a source");
            let span = compilation.text_span(span);

            assert_eq!(span.source_id(), tested, "only the test source has errors: {diagnostic:?}");

            let text = span.range().slice_str(&source).expect("an error lies in the source");

            (diagnostic.kind(), text.to_owned(), diagnostic.clone())
        })
        .collect()
}

fn assert_errors(body: &str, expected: &[(DiagnosticKind, &str)]) {
    let errors = errors(body);
    let errors = errors.iter().map(|(kind, text, _)| (*kind, text.as_str())).collect::<Vec<_>>();

    assert_eq!(errors, expected, "{body}");
}

#[test]
fn a_template_borrows_named_storage_and_owns_other_values() {
    assert_errors(
        r#"
        let mut count: i32 = 1;
        let template = f"{count} {name} {point.x} {SHARED} {number()} {count + 1} {"text"} {f"{name}"}";
        let text = template.to_string();

        count = 2;
        name = text;
        point.x = 3;
        "#,
        &[],
    );

    for (value, change) in [
        ("count", "count = 2;"),
        ("name", "name = \"\";"),
        ("point.x", "point.x = 2;"),
        ("seen.*", "count = 2;"),
        ("f\"{count}\"", "count = 2;"),
    ] {
        let place = change.split_once(" =").expect("each change is an assignment").0;

        assert_errors(
            &format!(
                r#"
                let mut count: i32 = 1;
                let seen = &count;
                let template = f"{{{value}}}";

                {change}
                take(template.to_string());
                "#
            ),
            &[(CheckingConflictingBorrow, place)],
        );
    }

    assert_errors(
        r#"
        let mut count: i32 = 1;
        let template = f"{count + 0}";

        count = 2;
        take(template.to_string());
        "#,
        &[],
    );
}

#[test]
fn a_text_can_be_built_from_its_own_old_value() {
    assert_errors(r#"name = f"{name}{point.x}".to_string();"#, &[]);
}

#[test]
fn a_template_does_not_outlive_what_it_borrows() {
    assert_errors(
        r#"
        let mut template = f"{point.x}";

        {
            let inner: i32 = 1;

            template = f"{inner}";
        }

        take(template.to_string());
        "#,
        &[(CheckingEscapingStorageDependency, "inner")],
    );
}

#[test]
fn a_template_where_a_string_is_expected_names_the_call_that_makes_one() {
    for call in [
        "take(f\"{name}\");",
        "read(&f\"{name}\");",
        "take(f\"text\");",
        "name = f\"{name}\";",
    ] {
        let errors = errors(call);

        let [(CheckingIncompatibleExpressionType, _, diagnostic)] = errors.as_slice() else {
            panic!("{call}: {errors:?}");
        };

        assert!(
            diagnostic
                .notes()
                .iter()
                .any(|note| note.kind() == DiagnosticNoteKind::MakeStringOfTemplate),
            "{call}: {diagnostic:?}"
        );
    }
}

#[test]
fn a_value_without_a_format_is_an_error_at_the_call_that_writes_it() {
    assert_errors(
        r#"take(f"a {Hidden {}} b".to_string());"#,
        &[(CheckingTypeLacksTrait, r#"f"a {Hidden {}} b".to_string()"#)],
    );
}

#[test]
fn names_in_a_template_are_ordinary_names() {
    assert_errors(r#"take(f"{missing}".to_string());"#, &[(BindingUnresolvedName, "missing")]);
}
