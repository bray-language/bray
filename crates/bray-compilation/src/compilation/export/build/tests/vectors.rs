use bray_diagnostics::{DiagnosticKind, SeverityKind};

use super::fixtures::{export, implementation_dependency, standard_library_compilation};

const VECTOR_SOURCES: [&str; 12] = [
    include_str!("../../../../../../../standard-library/std/src/std.bray"),
    include_str!("../../../../../../../standard-library/std/src/memory/pointer.bray"),
    include_str!("../../../../../../../standard-library/std/src/memory/storage.bray"),
    include_str!("../../../../../../../standard-library/std/src/memory/allocation.bray"),
    include_str!("../../../../../../../standard-library/std/src/memory/buffer.bray"),
    include_str!("../../../../../../../standard-library/std/src/memory/function.bray"),
    include_str!("../../../../../../../standard-library/std/src/numeric/policy.bray"),
    include_str!("../../../../../../../standard-library/std/src/numeric/limits.bray"),
    include_str!("../../../../../../../standard-library/std/src/simd/elements.bray"),
    include_str!("../../../../../../../standard-library/std/src/simd/mask.bray"),
    include_str!("../../../../../../../standard-library/std/src/simd/operators.bray"),
    include_str!("../../../../../../../standard-library/std/src/simd/vector.bray"),
];

/// Returns the kinds of the errors of a program that uses vectors from another package.
fn errors(declarations: &str) -> Vec<DiagnosticKind> {
    let dependency = implementation_dependency(export(&standard_library_compilation(VECTOR_SOURCES)));

    let source = format!("module app; using std.simd; using std.simd.SimdR32Divide; {declarations}");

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
            "const QUOTIENT: std.simd.Simd<r32, 2> =
                 std.simd.Simd<r32, 2>([1.0, 2.0]) / std.simd.Simd<r32, 2>([{divisor}, 1.0]);"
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
            "using std.simd.SimdConvert;
             impl ByteConvert = u8(ConvertTo<i8>) {{ consume func convert() -> i8 {{ return 42; }} }}
             func check() {{ let value = std.simd.Simd<u8, 4>.splat(200) as std.simd.Simd<{target}, 4>; }}"
        ))
    };

    assert_eq!(converted("i16"), []);
    assert_eq!(converted("i8"), [DiagnosticKind::CheckingNoApplicableCandidate]);
}

#[test]
fn generic_code_converts_a_vector_whose_constraints_it_states() {
    let widened = |constraints| {
        errors(&format!(
            "using std.numeric;
             using std.simd.SimdConvert;
             func widened<T>(pos values: std.simd.Simd<T, 4>) -> std.simd.Simd<i64, 4>
                 with(T: Copyable, vector_element<T>(){constraints})
             {{ return values as std.simd.Simd<i64, 4>; }}"
        ))
    };

    // The constraints about `i64` hold without being stated.
    assert_eq!(widened(", std.numeric.converts_losslessly<i64, T>()"), []);
    assert_eq!(widened(""), [DiagnosticKind::CheckingNoApplicableCandidate]);
}
