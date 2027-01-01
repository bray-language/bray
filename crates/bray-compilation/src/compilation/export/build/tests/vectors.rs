use bray_diagnostics::{DiagnosticKind, SeverityKind};

use super::fixtures::{export, implementation_dependency, standard_library_compilation};

const VECTOR_SOURCES: [&str; 4] = [
    include_str!("../../../../../../../standard-library/core/src/simd/elements.bray"),
    include_str!("../../../../../../../standard-library/core/src/simd/mask.bray"),
    include_str!("../../../../../../../standard-library/core/src/simd/operators.bray"),
    include_str!("../../../../../../../standard-library/core/src/simd/vector.bray"),
];

/// Returns the kinds of the errors of a program that uses vectors from another package.
fn errors(declarations: &str) -> Vec<DiagnosticKind> {
    let dependency = implementation_dependency(export(&standard_library_compilation(VECTOR_SOURCES)));

    let source = format!("module app; using core.simd; using core.simd.SimdR32Divide; {declarations}");

    crate::test_support::compilation_with_dependencies(&source, [dependency])
        .check_diagnostics()
        .iter()
        .filter(|diagnostic| diagnostic.severity() == SeverityKind::Error)
        .map(|diagnostic| diagnostic.kind())
        .collect()
}

#[test]
fn a_constant_reports_a_division_of_a_vector_by_zero() {
    let quotient = |divisor| {
        errors(&format!(
            "const QUOTIENT: core.simd.Simd<r32, 2> =
                 core.simd.Simd<r32, 2>([1.0, 2.0]) / core.simd.Simd<r32, 2>([{divisor}, 1.0]);"
        ))
    };

    assert_eq!(quotient("0.5"), []);

    for zero in ["0.0", "-0.0"] {
        assert_eq!(quotient(zero), [DiagnosticKind::CheckingConstantDivisionByZero], "{zero}");
    }
}

#[test]
fn a_vector_converts_only_with_a_built_in_conversion_of_its_elements() {
    let converted = |target| {
        errors(&format!(
            "using core.simd;
             impl ByteConvert = u8(ConvertTo<i8>) {{ consume func convert() -> i8 {{ return 42; }} }}
             func check() {{ let value = core.simd.Simd<u8, 4>.splat(200) as core.simd.Simd<{target}, 4>; }}"
        ))
    };

    assert_eq!(converted("i16"), []);
    assert_eq!(converted("i8"), [DiagnosticKind::CheckingNoConversion]);
}

#[test]
fn generic_code_converts_a_vector_whose_constraints_it_states() {
    let widened = |constraints| {
        errors(&format!(
            "using core.numeric;
             using core.simd;
             func widened<T>(pos values: core.simd.Simd<T, 4>) -> core.simd.Simd<i64, 4>
                 with(T: Copyable, vector_element<T>(){constraints})
             {{ return values as core.simd.Simd<i64, 4>; }}"
        ))
    };

    // The constraints about `i64` hold without being stated.
    assert_eq!(widened(", core.numeric.converts_losslessly<i64, T>()"), []);
    assert_eq!(widened(""), [DiagnosticKind::CheckingNoConversion]);
}
