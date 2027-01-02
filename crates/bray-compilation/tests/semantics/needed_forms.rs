//! Help for values that only need another form to fit their place.

use bray_compilation::{Compilation, CompilationRequest, SelectedTarget};
use bray_messages::DiagnosticRenderer;

use crate::core_library::core_library_dependency;
use crate::test_support::{package_identity, source_input};

const DECLARATIONS: &str = "
    module app;

    func size() -> usize { return 1; }
    async func later() -> bool { return true; }
";

#[test]
fn a_value_that_needs_another_form_gets_a_help_that_compiles() {
    for (signature, value, corrected, help) in [
        (
            "func test(pos count: usize?) -> usize",
            "return count;",
            "if let ?present = count { return present; } return 0;",
            "The value can be absent.",
        ),
        (
            "func test(pos count: (&usize)?) -> usize",
            "return count;",
            "if let ?present = count { return present.*; } return 0;",
            "The value can be absent.",
        ),
        (
            "struct Counter { mut count: usize; mut func next() { self.count += 1; } } func test(pos counter: Counter)",
            "counter.next();",
            "let mut own = counter; own.next();",
            "Declare the binding, parameter or method with `mut`",
        ),
        (
            "func test() -> string",
            "return size().to_string();",
            "return f\"{size()}\".to_string();",
            "Put the value into a template literal",
        ),
        (
            "func test(pos count: Result<usize, string>) -> Result<bool, string>",
            "let value: usize = count; return Ok(value == 1);",
            "let value: usize = try count; return Ok(value == 1);",
            "The value can be an error.",
        ),
        (
            "async func test() -> usize",
            "let value: bool = later(); return 1;",
            "let value: bool = await later(); _ = value; return 1;",
            "Write `await` before the call",
        ),
        (
            "func test() -> Result<usize, string>",
            "return size();",
            "return Ok(size());",
            "Write `Ok(value)` for a success",
        ),
        (
            "func test(pos problem: string) -> Result<usize, string>",
            "return problem;",
            "return Error(problem);",
            "Write `Ok(value)` for a success",
        ),
        (
            "func test() -> string",
            "return size();",
            "return f\"{size()}\".to_string();",
            "Put the value into a template literal",
        ),
        (
            "func test() -> string",
            "let letter = 'a'; return letter;",
            "let letter = 'a'; return f\"{letter}\".to_string();",
            "Put the value into a template literal",
        ),
        (
            "func test() -> string",
            "return 'a';",
            "return \"a\";",
            "A character has single quotes",
        ),
        (
            "func test(pos letter: char) -> bool",
            "return letter == \"a\";",
            "return letter == 'a';",
            "A character has single quotes",
        ),
        (
            "func test(pos letter: char) -> u32",
            "return letter;",
            "return letter.code_point();",
            "`letter.code_point()` gives the Unicode number",
        ),
        (
            "func test(pos number: u32) -> char?",
            "return number;",
            "return char.from_code_point(number);",
            "`letter.code_point()` gives the Unicode number",
        ),
        (
            "func test(pos radius: r64) -> r64",
            "return radius * 2;",
            "return radius * 2.0;",
            "Write a real number with a decimal point",
        ),
        (
            "func test() -> (r64, r32?)",
            "return (-3, 1.5);",
            "return (-3.0, 1.5);",
            "Write a real number with a decimal point",
        ),
        (
            "func test() -> i32",
            "return \"3\";",
            "return 3;",
            "Read the number with `parse`",
        ),
        (
            "func test() -> bool",
            "return size();",
            "return size() != 0;",
            "A number is neither true nor false.",
        ),
        (
            "func test()",
            "return size();",
            "_ = size();",
            "Only a function with a result type returns a value.",
        ),
    ] {
        // A template literal needs the package `core`.
        let check = |body: &str| {
            let source = source_input(&format!("{DECLARATIONS}{signature} {{ {body} }}"), 0);

            let request = CompilationRequest::new(package_identity(), vec![source])
                .with_dependency_interfaces([core_library_dependency(&SelectedTarget::baseline())]);

            Compilation::load(request)
        };

        let wrong = check(value);

        let errors = wrong
            .check_diagnostics()
            .errors()
            .map(|error| DiagnosticRenderer::english().render(error))
            .collect::<Vec<_>>();

        let [error] = errors.as_slice() else {
            panic!("{signature} {value} must have one error: {errors:#?}");
        };

        let Some(note) = error.notes().last() else {
            panic!("{signature} {value} must have a help: {error:#?}");
        };

        assert!(note.message().starts_with(help), "{signature} {value}: {note:?}");

        let corrected = check(corrected);

        assert!(
            !corrected.check_diagnostics().has_errors(),
            "{signature}: {:?}",
            corrected.check_diagnostics()
        );
    }
}
