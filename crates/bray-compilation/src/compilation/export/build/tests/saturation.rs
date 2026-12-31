use bray_diagnostics::DiagnosticKind;
use bray_symbols::ConstantValueKind;

use super::fixtures::{execution_consumer, source_constant_value, standard_library_compilation};

pub(super) const NUMERIC_SOURCES: [&str; 3] = [
    include_str!("../../../../../../../standard-library/std/src/std.bray"),
    include_str!("../../../../../../../standard-library/std/src/numeric/policy.bray"),
    include_str!("../../../../../../../standard-library/std/src/numeric/limits.bray"),
];

#[test]
fn numeric_saturation_and_wrapping_agree_in_source_and_imported_constants() {
    let provider = standard_library_compilation(NUMERIC_SOURCES);

    for (policy, source_type, target_type, value, expected) in [
        ("saturate_to", "i32", "u8", "300", "255"),
        ("saturate_to", "i32", "u8", "-1", "0"),
        ("saturate_to", "i32", "u8", "200", "200"),
        ("saturate_to", "u8", "i8", "200", "127"),
        ("saturate_to", "i128", "i8", "i128.MIN", "i8.MIN"),
        ("saturate_to", "u128", "i128", "u128.MAX", "i128.MAX"),
        ("saturate_to", "r64", "u8", "255.9", "255"),
        ("saturate_to", "r64", "u8", "256.0", "255"),
        ("saturate_to", "r64", "u8", "-0.9", "0"),
        ("saturate_to", "r64", "u8", "-1.0", "0"),
        ("saturate_to", "r64", "i8", "-128.9", "i8.MIN"),
        ("saturate_to", "r64", "i8", "-129.0", "i8.MIN"),
        ("saturate_to", "r64", "i64", "9223372036854775808.0", "i64.MAX"),
        ("saturate_to", "r64", "i128", "-1.0e300", "i128.MIN"),
        ("saturate_to", "r64", "u128", "1.0e300 * 1.0e300", "u128.MAX"),
        ("saturate_to", "r64", "i64", "-1.0e300 * 1.0e300", "i64.MIN"),
        ("wrap_to", "i32", "u8", "300", "44"),
        ("wrap_to", "i32", "u8", "-1", "255"),
        ("wrap_to", "u8", "i8", "200", "-56"),
        ("wrap_to", "i8", "u128", "-1", "u128.MAX"),
    ] {
        let source = format!(
            r#"
            module app;

            const INPUT: {source_type} = {value};
            const VALUE: {target_type} = INPUT.{policy}<{target_type}>();
            const CORRECT: bool = VALUE == {expected};
        "#
        );

        let local = standard_library_compilation(NUMERIC_SOURCES.into_iter().chain([source.as_str()]));
        let imported = execution_consumer(&provider, &source);

        for compilation in [&local, &imported] {
            bray_testing::assert_error_free(compilation.check_diagnostics(), true, &source);

            assert_eq!(
                source_constant_value(compilation, "CORRECT").kind(),
                &ConstantValueKind::Boolean(true),
                "{source}"
            );
        }
    }
}

#[test]
fn numeric_saturation_requires_a_value_other_than_nan() {
    let provider = standard_library_compilation(NUMERIC_SOURCES);

    for (condition, valid) in [
        ("true", false),
        ("value != 1.0", false),
        ("value == value", true),
        ("value < 300.0", true),
        ("std.numeric.in_saturation_domain<u8>(value)", true),
    ] {
        let source = format!(
            r#"
            module app;

            using std.numeric;

            func limited(pos value: r64) -> u8
                requires({condition})
            {{
                return value.saturate_to<u8>();
            }}
        "#
        );

        let local = standard_library_compilation(NUMERIC_SOURCES.into_iter().chain([source.as_str()]));
        let imported = execution_consumer(&provider, &source);

        for compilation in [&local, &imported] {
            bray_testing::assert_error_free(compilation.check_diagnostics(), valid, &source);

            if !valid {
                bray_testing::assert_goal_state_diagnostic_kind(
                    compilation.check_diagnostics(),
                    DiagnosticKind::CheckingRequirementNotProven,
                );
            }
        }
    }
}

#[test]
fn a_test_of_the_input_domain_allows_the_conversion() {
    let provider = standard_library_compilation(NUMERIC_SOURCES);

    for (policy, domain) in [
        ("truncate_to", "in_truncation_domain"),
        ("saturate_to", "in_saturation_domain"),
        ("round_to", "in_rounding_domain"),
    ] {
        let source = format!(
            r#"
            module app;

            using std.numeric;

            func required(pos value: r64) -> u8
                requires(std.numeric.{domain}<u8>(value))
            {{
                return value.{policy}<u8>();
            }}

            func tested(pos value: r64) -> u8
            {{
                if std.numeric.{domain}<u8>(value)
                {{
                    return required(value);
                }}

                return 0;
            }}
        "#
        );

        let local = standard_library_compilation(NUMERIC_SOURCES.into_iter().chain([source.as_str()]));
        let imported = execution_consumer(&provider, &source);

        for compilation in [&local, &imported] {
            bray_testing::assert_error_free(compilation.check_diagnostics(), true, &source);
        }
    }
}

#[test]
fn numeric_policies_reject_types_that_they_have_no_result_for() {
    let provider = standard_library_compilation(NUMERIC_SOURCES);

    for (policy, source_type, target_type) in [
        ("saturate_to", "i32", "r64"),
        ("saturate_to", "r32", "r64"),
        ("saturate_to", "bool", "u8"),
        ("saturate_to", "char", "u32"),
        ("saturate_to", "c64", "u8"),
        ("round_to", "i32", "i64"),
        ("round_to", "bool", "r32"),
        ("round_to", "r64", "c64"),
        ("wrap_to", "r64", "u8"),
        ("wrap_to", "u8", "r64"),
        ("wrap_to", "char", "u8"),
    ] {
        let source = format!(
            r#"
            module app;

            func invalid(pos value: {source_type}) -> {target_type}
            {{
                return value.{policy}<{target_type}>();
            }}
        "#
        );

        let local = standard_library_compilation(NUMERIC_SOURCES.into_iter().chain([source.as_str()]));
        let imported = execution_consumer(&provider, &source);

        let expected = match (policy, source_type) {
            ("wrap_to", "u8") => DiagnosticKind::CheckingTypeConditionNotSatisfied,
            // Only integers have the method.
            ("wrap_to", _) => DiagnosticKind::CheckingMissingViewImplementation,
            _ => DiagnosticKind::CheckingNoApplicableCandidate,
        };

        for compilation in [&local, &imported] {
            bray_testing::assert_goal_state_diagnostic_kind(compilation.check_diagnostics(), expected);
        }
    }
}

#[test]
fn a_constant_function_uses_the_integer_policies() {
    let source = "
        module app;

        const func hash_of(pos text: &[u8]) -> u32
        {
            let mut hash: u32 = 2166136261;

            for byte in text.*
            {
                hash = (hash ^ byte.* as u32).wrapping_multiply(16777619);
            }

            return hash;
        }

        const BYTES: [u8; 3] = [97, 98, 99];
        const LOWEST: i8 = i8.MIN;

        const HASHES: bool = hash_of(&BYTES[..]) == 440920331;
        const SATURATES: bool = LOWEST.saturating_subtract(1) == LOWEST;
        const FITS: bool = LOWEST.checked_add(1) == -127;
        const OVERFLOWS: bool = LOWEST.checked_divide(-1) matches none;
    ";

    let compilation = standard_library_compilation(NUMERIC_SOURCES.into_iter().chain([source]));

    bray_testing::assert_error_free(compilation.check_diagnostics(), true, source);

    for name in ["HASHES", "SATURATES", "FITS", "OVERFLOWS"] {
        assert_eq!(
            source_constant_value(&compilation, name).kind(),
            &ConstantValueKind::Boolean(true),
            "{name}"
        );
    }
}
