use bray_diagnostics::DiagnosticKind;

use super::call_requirements::unproven_calls;
use super::support::fixtures::assert_source_errors;

#[test]
fn every_program_can_read_the_bounds_of_a_range() {
    assert_source_errors(
        "
            module app;

            const SPAN: Range<i32> = 2..6;
            const FIRST: i32 = SPAN.start;
            const LAST: i32 = SPAN.end;

            func ends() -> [i32; FIRST as usize] { return [FIRST, LAST]; }

            func width(pos range: Range<u8>) -> u8
                requires(range.start <= range.end)
            {
                return range.end - range.start;
            }

            func skip(pos range: &mut Range<i32>) { range.start = range.end; }
        ",
        &[],
        "the bounds of a range",
    );
}

#[test]
fn a_program_can_change_only_the_start_of_a_range_and_cannot_build_one_from_fields() {
    for (body, expected) in [
        ("let mut range: Range<i32> = 1..3; range.start = 2;", None),
        (
            "let range: Range<i32> = 1..3; range.start = 2;",
            Some((DiagnosticKind::CheckingMissingMutationAuthority, "range.start")),
        ),
        (
            "let mut range: Range<i32> = 1..3; range.end = 2;",
            Some((DiagnosticKind::CheckingMissingMutationAuthority, "range.end")),
        ),
        (
            "let range = Range<i32> { start = 1, end = 2 };",
            Some((DiagnosticKind::CheckingTypeNotConstructible, "Range<i32> { start = 1, end = 2 }")),
        ),
    ] {
        let source = format!("module app; func run() {{ {body} }}");

        assert_source_errors(&source, expected.as_slice(), body);
    }
}

#[test]
fn a_step_of_a_range_ends_what_is_known_about_its_start() {
    let source = "
        module app;

        func low(pos range: &Range<i32>) requires(range.start < 4) {}
        func short(pos range: &Range<i32>) requires(range.end < 9) {}

        func step(pos range: &mut Range<i32>) { _ = range.next(); }

        func called(pos given: Range<i32>) requires(given.start < 4, given.end < 9)
        {
            let mut range: Range<i32> = given;

            low(&range);

            _ = range.next();

            low(&range);
            short(&range);
        }

        func handed_on(pos given: Range<i32>) requires(given.start < 4, given.end < 9)
        {
            let mut range: Range<i32> = given;

            step(&mut range);
            low(&range);
            short(&range);
        }
    ";

    assert_eq!(unproven_calls(source, &[]), ["low(&range)", "low(&range)"]);
}
