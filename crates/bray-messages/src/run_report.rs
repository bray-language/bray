use bray_diagnostics::{
    DiagnosticBoundsCheck, DiagnosticCondition, DiagnosticIntegerCheck, DiagnosticName, DiagnosticType,
};

use crate::catalog::english;

/// The side of a contract that a running program found broken.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FailedContractClause {
    /// The caller did not meet a requirement.
    Requirement,
    /// The callable did not keep a promise.
    Promise,
}

/// Renderer for the failures that a running program reports.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RunReportMessageRenderer;

impl RunReportMessageRenderer {
    /// Creates an English renderer.
    pub const fn english() -> Self {
        Self
    }

    /// Renders the text before and after the error value in the report of a cleanup failure. `location` is the source
    /// file and the line of the declaration that failed.
    pub fn cleanup_failure(
        self,
        error: &DiagnosticType,
        declaration: &DiagnosticName,
        location: Option<(&str, u32)>,
    ) -> (String, String) {
        english::run_report_cleanup_failure(error, declaration, location)
    }

    /// Renders the failure of a check of a built-in operator on integers of the type `ty`.
    pub fn failed_integer_check(self, check: DiagnosticIntegerCheck, ty: &DiagnosticType) -> String {
        english::run_report_failed_integer_check(check, ty)
    }

    /// Renders the failure of a check of an index or a slice range.
    pub fn failed_bounds_check(self, check: DiagnosticBoundsCheck) -> String {
        english::run_report_failed_bounds_check(check).to_owned()
    }

    /// Renders the failure of an asserted condition of a contract.
    pub fn failed_contract(self, clause: FailedContractClause, condition: &DiagnosticCondition) -> String {
        english::run_report_failed_contract(clause, condition)
    }

    /// Renders the failure of an assertion without a message. `condition` is its text in the source.
    pub fn failed_assertion(self, condition: &str) -> String {
        english::run_report_failed_assertion(condition)
    }

    /// Renders a value whose content the report can't show.
    pub fn unreadable_value(self, ty: &DiagnosticType) -> String {
        english::run_report_unreadable_value(ty)
    }
}

#[cfg(test)]
mod tests {
    use bray_diagnostics::{DiagnosticBoundsCheck, DiagnosticCondition, DiagnosticIntegerCheck, DiagnosticType};

    use super::{FailedContractClause, RunReportMessageRenderer};
    use crate::test_support::name;

    #[test]
    fn a_cleanup_failure_names_the_type_the_declaration_and_the_location() {
        let render = |location| {
            RunReportMessageRenderer::english().cleanup_failure(&DiagnosticType::I32, &name("finalize"), location)
        };

        assert_eq!(
            render(Some(("app.bray", 5))),
            (
                "cleanup failed: error ".to_owned(),
                " of type i32 from finalize at app.bray:5\n".to_owned()
            )
        );

        assert_eq!(render(None).1, " of type i32 from finalize\n");
    }

    #[test]
    fn a_failed_check_says_what_went_wrong() {
        let messages = RunReportMessageRenderer::english();
        let integer = |check| messages.failed_integer_check(check, &DiagnosticType::U8);

        assert_eq!(
            integer(DiagnosticIntegerCheck::Addition),
            "integer overflow: the result of the addition does not fit in u8"
        );

        assert_eq!(integer(DiagnosticIntegerCheck::Divisor), "division by zero");

        assert_eq!(
            integer(DiagnosticIntegerCheck::ShiftAmount { bits: 8 }),
            "the shift amount is not between 0 and 7"
        );

        assert_eq!(
            messages.failed_bounds_check(DiagnosticBoundsCheck::Index),
            "index out of range: the index is not less than the length"
        );

        assert_eq!(
            messages.failed_contract(FailedContractClause::Requirement, &DiagnosticCondition::Boolean(false)),
            "requirement not met: false"
        );

        assert_eq!(
            messages.failed_assertion("left  ==\n    right"),
            "assertion failed: left == right"
        );
    }
}
