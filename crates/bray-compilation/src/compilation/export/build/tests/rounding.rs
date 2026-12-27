use bray_symbols::ConstantValueKind;

use super::fixtures::{export, implementation_dependency, source_constant_value, standard_library_compilation};
use super::saturation::NUMERIC_SOURCES;

/// The rules in the order of the expected results below.
const RULES: [&str; 5] = [
    "NearestEven",
    "TowardZero",
    "TowardNegativeInfinity",
    "TowardPositiveInfinity",
    "AwayFromZero",
];

#[test]
fn rounding_follows_its_rule_in_source_and_imported_constants() {
    let provider = standard_library_compilation(NUMERIC_SOURCES);
    let dependency = implementation_dependency(export(&provider));

    for (source_type, target_type, value, expected) in [
        ("r64", "i32", "2.5", ["2", "2", "2", "3", "3"]),
        ("r64", "i32", "3.5", ["4", "3", "3", "4", "4"]),
        ("r64", "i32", "-2.5", ["-2", "-2", "-3", "-2", "-3"]),
        ("r64", "i8", "-128.0", ["std.numeric.I8_MIN"; 5]),
        ("r64", "u8", "254.75", ["255", "254", "254", "255", "255"]),
        ("r64", "r32", "-0.1", ["-0.1", "-0.099999994", "-0.1", "-0.099999994", "-0.1"]),
        (
            "r64",
            "r32",
            "1.0e300",
            [
                "1.0e30 * 1.0e30",
                "3.4028235e38",
                "3.4028235e38",
                "1.0e30 * 1.0e30",
                "1.0e30 * 1.0e30",
            ],
        ),
        (
            "i32",
            "r32",
            "-16777217",
            [
                "-16777216.0",
                "-16777216.0",
                "-16777218.0",
                "-16777216.0",
                "-16777218.0",
            ],
        ),
        (
            "u64",
            "r32",
            "std.numeric.U64_MAX",
            [
                "18446744073709551616.0",
                "18446742974197923840.0",
                "18446742974197923840.0",
                "18446744073709551616.0",
                "18446744073709551616.0",
            ],
        ),
        ("r32", "r64", "0.5", ["0.5"; 5]),
    ] {
        for (rule, expected) in RULES.into_iter().zip(expected) {
            let source = format!(
                r#"
                module app;

                using std.numeric;

                const INPUT: {source_type} = {value};
                const VALUE: {target_type} = std.numeric.round_to<{target_type}>(INPUT, rule = {rule});
                const EXPECTED: {target_type} = {expected};
                const CORRECT: bool = VALUE == EXPECTED;
            "#
            );

            let local = standard_library_compilation(NUMERIC_SOURCES.into_iter().chain([source.as_str()]));
            let imported = crate::test_support::compilation_with_dependencies(&source, [dependency.clone()]);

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
}
