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
        ("saturate_to", "i128", "i8", "std.numeric.I128_MIN", "std.numeric.I8_MIN"),
        ("saturate_to", "u128", "i128", "std.numeric.U128_MAX", "std.numeric.I128_MAX"),
        ("saturate_to", "r64", "u8", "255.9", "255"),
        ("saturate_to", "r64", "u8", "256.0", "255"),
        ("saturate_to", "r64", "u8", "-0.9", "0"),
        ("saturate_to", "r64", "u8", "-1.0", "0"),
        ("saturate_to", "r64", "i8", "-128.9", "std.numeric.I8_MIN"),
        ("saturate_to", "r64", "i8", "-129.0", "std.numeric.I8_MIN"),
        ("saturate_to", "r64", "i64", "9223372036854775808.0", "std.numeric.I64_MAX"),
        ("saturate_to", "r64", "i128", "-1.0e300", "std.numeric.I128_MIN"),
        ("saturate_to", "r64", "u128", "1.0e300 * 1.0e300", "std.numeric.U128_MAX"),
        ("saturate_to", "r64", "i64", "-1.0e300 * 1.0e300", "std.numeric.I64_MIN"),
        ("wrap_to", "i32", "u8", "300", "44"),
        ("wrap_to", "i32", "u8", "-1", "255"),
        ("wrap_to", "u8", "i8", "200", "-56"),
        ("wrap_to", "i8", "u128", "-1", "std.numeric.U128_MAX"),
    ] {
        let source = format!(
            r#"
            module app;

            using std.numeric;

            const INPUT: {source_type} = {value};
            const VALUE: {target_type} = std.numeric.{policy}<{target_type}>(INPUT);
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
                return std.numeric.saturate_to<u8>(value);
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
                return std.numeric.{policy}<u8>(value);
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

            using std.numeric;

            func invalid(pos value: {source_type}) -> {target_type}
            {{
                return std.numeric.{policy}<{target_type}>(value);
            }}
        "#
        );

        let local = standard_library_compilation(NUMERIC_SOURCES.into_iter().chain([source.as_str()]));
        let imported = execution_consumer(&provider, &source);

        let expected = if policy == "wrap_to" {
            DiagnosticKind::CheckingTypeConditionNotSatisfied
        } else {
            DiagnosticKind::CheckingNoApplicableCandidate
        };

        for compilation in [&local, &imported] {
            bray_testing::assert_goal_state_diagnostic_kind(compilation.check_diagnostics(), expected);
        }
    }
}
