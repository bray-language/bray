use bray_diagnostics::DiagnosticKind;

use super::support::fixtures::source_errors;

const CONFLICT: DiagnosticKind = DiagnosticKind::CheckingConflictingCallableOverloadSignature;

#[test]
fn a_call_can_leave_out_the_defaulted_parameters_of_an_arm() {
    let errors = |call: &str| {
        source_errors(&format!(
            "module app;

            func read_text(pos text: &string, radix: u8 = 10, strict: bool) -> bool
            {{
                return strict && radix == 10 && text.* == \"\";
            }}

            func read_flag(pos flag: bool, pos other: bool = false) -> u8
            {{
                return if flag == other {{ yield 1; }} else {{ yield 0; }};
            }}

            overload read = {{ read_text, read_flag }}

            struct Reader {{ base: u8; }}

            impl Reader
            {{
                func next_byte(pos count: u8, step: u8 = 1) -> u8 {{ return self.base + count * step; }}
                func next_text(pos text: &string, step: u8 = 1) -> bool {{ return step == 1 && text.* == \"\"; }}

                overload next = {{ next_byte, next_text }}
            }}

            func check(pos reader: Reader) {{ let result: {call}; _ = result; }}"
        ))
    };

    for call in [
        "bool = read(&\"1\", strict = true)",
        "bool = read(&\"1\", radix = 2, strict = true)",
        "u8 = read(true)",
        "u8 = read(true, false)",
        "u8 = reader.next(2)",
        "u8 = reader.next(2, step = 3)",
        "bool = reader.next(&\"\")",
    ] {
        assert_eq!(errors(call), [], "{call}");
    }

    // A parameter without a default must still be supplied.
    assert_eq!(
        errors("bool = read(&\"1\")"),
        [(DiagnosticKind::CheckingIncompatibleCandidate, "read(&\"1\")".to_owned())]
    );
}

#[test]
fn arms_conflict_when_a_call_that_leaves_out_defaults_matches_both() {
    for (first, second, conflicts) in [
        // `find(true)` matches both.
        ("pos value: bool, skip: u8 = 0", "pos value: bool", true),
        ("pos value: bool, skip: u8 = 0", "pos value: bool, limit: u8 = 0", true),
        (
            "pos value: bool, pos skip: u8 = 0",
            "pos value: bool, pos limit: bool = false",
            true,
        ),
        ("value: bool = true", "", true),
        // `find(true, skip = 1)` matches both, although each arm has a default for another parameter.
        (
            "pos value: bool, skip: u8, limit: u8 = 0",
            "pos value: bool, skip: u8 = 0",
            true,
        ),
        (
            "pos value: bool, pos skip: u8, limit: u8 = 0",
            "pos value: bool, pos count: u8 = 0",
            true,
        ),
        // One arm needs a parameter that the other one doesn't have.
        ("pos value: bool, skip: u8", "pos value: bool", false),
        (
            "pos value: bool, skip: u8, limit: u8 = 0",
            "pos value: bool, limit: u8 = 0",
            false,
        ),
        // The parameter that both calls need tells the arms apart.
        ("pos value: bool, skip: u8 = 0", "pos value: &string, skip: u8 = 0", false),
        ("pos value: bool, skip: u8", "pos value: bool, skip: bool = false", false),
        ("value: bool, skip: u8 = 0", "pos other: bool, skip: u8 = 0", false),
    ] {
        let source = format!(
            "module app;
            func find_first({first}) {{}}
            func find_second({second}) {{}}
            overload find = {{ find_first, find_second }}"
        );

        let expected = if conflicts {
            vec![
                (CONFLICT, "find_first".to_owned()),
                (CONFLICT, "find_second".to_owned()),
            ]
        } else {
            Vec::new()
        };

        assert_eq!(source_errors(&source), expected, "({first}) and ({second})");
    }
}

#[test]
fn an_arm_that_needs_fewer_defaults_is_not_preferred() {
    // The types differ, but the literal fits both.
    let errors = source_errors(
        "module app;
        func small(pos value: u8, scale: u8 = 1) {}
        func large(pos value: u16) {}
        overload take = { small, large }
        func check() { take(5); take(5 as u8); take(5 as u16); }",
    );

    assert!(
        matches!(&errors[..], [(DiagnosticKind::CheckingAmbiguousCandidate, _)]),
        "{errors:?}"
    );
}
