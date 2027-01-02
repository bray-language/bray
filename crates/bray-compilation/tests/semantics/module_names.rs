use bray_diagnostics::DiagnosticKind;

use crate::support::fixtures::assert_source_errors;

/// Returns a program with a module `lines` and a module `app` with `content`.
fn program(content: &str) -> String {
    format!(
        r#"
module lines
{{
    func one() -> i32
    {{
        return 1;
    }}
}}

module lines.long
{{
    func two() -> i32
    {{
        return 2;
    }}
}}

module app
{{
{content}
}}
"#
    )
}

#[test]
fn a_module_that_is_not_used_does_not_reserve_its_name() {
    for content in [
        "func count(pos lines: i32) -> i32 { return lines + 1; }",
        "func count() -> i32 { let lines: i32 = 1; return lines + 1; }",
        "func count(pos numbers: (i32, i32)) -> i32 { let (lines, words) = numbers; return lines + words; }",
        "func count() -> i32 { for lines in 0..3 { return lines; } return 0; }",
        "const lines: i32 = 1; func count() -> i32 { return lines + 1; }",
        "struct lines { length: i32; } func count(pos all: lines) -> i32 { return all.length; }",
    ] {
        assert_source_errors(&program(content), &[], content);
    }
}

#[test]
fn a_local_can_not_have_the_name_of_a_visible_module() {
    for (content, name) in [
        ("using lines; func count() -> i32 { let lines: i32 = lines.one(); return lines; }", "lines"),
        ("using lines.long; func count() -> i32 { let lines: i32 = lines.long.two(); return 1; }", "lines"),
        ("func count() -> i32 { let app: i32 = 1; return 1; }", "app"),
    ] {
        assert_source_errors(
            &program(content),
            &[(DiagnosticKind::BindingNameAlreadyDefined, name)],
            content,
        );
    }
}

#[test]
fn a_declaration_can_not_have_the_name_of_a_used_module() {
    let content = "using lines; const lines: i32 = 1; func count() -> i32 { return lines; }";

    assert_source_errors(
        &program(content),
        &[
            (DiagnosticKind::BindingAmbiguousName, "lines"),
            (DiagnosticKind::BindingAmbiguousName, "lines"),
        ],
        content,
    );
}
