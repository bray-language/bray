//! Parentheses around a whole expression or a single value give a warning that can remove them.

use bray_diagnostics::{DiagnosticBag, DiagnosticKind};
use bray_testing::assert_goal_state_diagnostic_kind;

use crate::test_support::compilation;

fn source_of(statement: &str) -> String {
    format!("module app; func example(first: bool, second: bool, count: i32) -> bool {{ {statement} }}")
}

/// Returns the warnings of a source and the source after the edits of all of them.
fn warnings_and_corrected(source: &str) -> (DiagnosticBag, String) {
    let compilation = compilation(source);

    let warnings = compilation
        .check_diagnostics()
        .by_kind(DiagnosticKind::BindingUnnecessaryParentheses)
        .cloned()
        .collect::<DiagnosticBag>();

    let mut edits = warnings
        .iter()
        .flat_map(|warning| warning.suggestions())
        .flat_map(|suggestion| suggestion.edits())
        .map(|edit| (compilation.text_span(edit.span()).range(), edit.replacement().to_owned()))
        .collect::<Vec<_>>();

    edits.sort_by_key(|(range, _)| range.start());

    let mut corrected = source.to_owned();

    for (range, replacement) in edits.iter().rev() {
        corrected.replace_range(range.start().bytes() as usize..range.end().bytes() as usize, replacement);
    }

    (warnings, corrected)
}

#[test]
fn unnecessary_parentheses_warn_and_can_be_removed() {
    for (statement, expected) in [
        ("return (first && second && count > 0);", "return first && second && count > 0;"),
        (
            "if (first) { return second; } return count > 0;",
            "if first { return second; } return count > 0;",
        ),
        ("return first && second && (count) > 0;", "return first && second && count > 0;"),
    ] {
        let (warnings, corrected) = warnings_and_corrected(&source_of(statement));

        assert_eq!(warnings.iter().count(), 1, "{statement}");
        assert_goal_state_diagnostic_kind(&warnings, DiagnosticKind::BindingUnnecessaryParentheses);
        assert_eq!(corrected, source_of(expected));
    }
}

#[test]
fn needed_parentheses_and_those_for_readers_give_no_warning() {
    for statement in [
        "return (first || second) && count > 0;",
        "return (first && second) || count > 0;",
        "return (count == 0) && first && second;",
    ] {
        let (warnings, _) = warnings_and_corrected(&source_of(statement));

        assert!(warnings.is_empty(), "{statement}: {warnings:?}");
    }
}

#[test]
fn an_error_hides_the_warning() {
    let (warnings, _) = warnings_and_corrected(&source_of("missing; return (first && second && count > 0);"));

    assert!(warnings.is_empty(), "{warnings:?}");
}
