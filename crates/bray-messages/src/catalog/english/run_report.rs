use bray_diagnostics::{
    DiagnosticBoundsCheck, DiagnosticCondition, DiagnosticIntegerCheck, DiagnosticName, DiagnosticType,
};

use super::argument::{format_english_type, format_separate_condition};
use crate::FailedContractClause;

pub(crate) fn cleanup_failure(
    error: &DiagnosticType,
    declaration: &DiagnosticName,
    location: Option<(&str, u32)>,
) -> (String, String) {
    let error = format_english_type(error);
    let location = location.map_or_else(String::new, |(file, line)| format!(" at {file}:{line}"));

    (
        "cleanup failed: error ".to_owned(),
        format!(" of type {error} from {declaration}{location}\n"),
    )
}

pub(crate) fn failed_integer_check(check: DiagnosticIntegerCheck, ty: &DiagnosticType) -> String {
    let value = match check {
        DiagnosticIntegerCheck::Divisor => return "division by zero".to_owned(),
        DiagnosticIntegerCheck::Exponent => return "the exponent is negative".to_owned(),
        DiagnosticIntegerCheck::ShiftAmount { bits } => {
            return format!("the shift amount is not between 0 and {}", bits - 1);
        }
        DiagnosticIntegerCheck::Negation => "the negated value",
        DiagnosticIntegerCheck::Addition => "the result of the addition",
        DiagnosticIntegerCheck::Subtraction => "the result of the subtraction",
        DiagnosticIntegerCheck::Multiplication => "the result of the multiplication",
        DiagnosticIntegerCheck::Division => "the result of the division",
        DiagnosticIntegerCheck::Power => "the power",
    };

    format!("integer overflow: {value} does not fit in {}", format_english_type(ty))
}

pub(crate) const fn failed_bounds_check(check: DiagnosticBoundsCheck) -> &'static str {
    match check {
        DiagnosticBoundsCheck::Index => "index out of range: the index is not less than the length",
        DiagnosticBoundsCheck::SliceStart => "slice out of range: the start is after the end",
        DiagnosticBoundsCheck::SliceEnd => "slice out of range: the end is greater than the length",
    }
}

pub(crate) fn failed_contract(clause: FailedContractClause, condition: &DiagnosticCondition) -> String {
    let condition = format_separate_condition(condition);

    match clause {
        FailedContractClause::Requirement => format!("requirement not met: {condition}"),
        FailedContractClause::Promise => format!("promise not kept: {condition}"),
    }
}

pub(crate) fn failed_assertion(condition: &str) -> String {
    let condition = condition.split_whitespace().collect::<Vec<_>>().join(" ");

    format!("assertion failed: {condition}")
}

pub(crate) fn unreadable_value(ty: &DiagnosticType) -> String {
    format!("<{}>", format_english_type(ty))
}
