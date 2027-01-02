use std::collections::BTreeMap;

use bray_bound_tree::{
    BoundCallableTarget, BoundExpression, BoundExpressionId, BoundStructuredExpression, BoundStructuredExpressionKind,
    BoundUnit, CheckedSemanticSelections, SemanticSelection,
};
use bray_checker::contract_argument_names;
use bray_diagnostics::{DiagnosticBoundsCheck, DiagnosticIntegerCheck, DiagnosticName};
use bray_lowering::{BoundsReports, ErasedRequirementReports, FailureReports};
use bray_messages::{FailedContractClause, RunReportMessageRenderer};
use bray_symbols::{ConstantTermId, ConstantValueId, TypeId};

use crate::compilation::Compilation;
use crate::compilation::template::{explicit_parameters, parameter_names};
use crate::fact::{CancellationToken, FactQueryError};

impl Compilation {
    /// Returns what the failed checks of a unit report, other than those of its contracts and its operators.
    pub(super) fn lowering_failure_reports(
        &self,
        unit: &BoundUnit,
        selections: &CheckedSemanticSelections,
        cancellation: &CancellationToken,
    ) -> Result<FailureReports, FactQueryError> {
        // Only a unit that runs can check something.
        let runs = unit.key().kind().uses_machine_arithmetic() || unit.key().is_static_initializer();

        let (bounds, assertions) = if runs {
            (self.bounds_reports(unit)?, self.assertion_reports(unit)?)
        } else {
            (None, BTreeMap::new())
        };

        Ok(FailureReports {
            bounds,
            erased_requirements: self.erased_requirement_reports(selections, cancellation)?,
            assertions,
        })
    }

    /// Returns the reports of the indexes and slice ranges of a unit, or `None` if the unit has none.
    fn bounds_reports(&self, unit: &BoundUnit) -> Result<Option<BoundsReports>, FactQueryError> {
        let selects = structured_expressions(unit).any(|(_, expression)| {
            matches!(
                expression.kind(),
                BoundStructuredExpressionKind::ElementIndex | BoundStructuredExpressionKind::SliceIndex
            )
        });

        if !selects {
            return Ok(None);
        }

        let report = |check| self.intern_report(RunReportMessageRenderer::english().failed_bounds_check(check));

        Ok(Some(BoundsReports {
            index: report(DiagnosticBoundsCheck::Index)?,
            start: report(DiagnosticBoundsCheck::SliceStart)?,
            end: report(DiagnosticBoundsCheck::SliceEnd)?,
        }))
    }

    /// Returns the reports of the assertions of a unit that have no message. Each one shows its condition.
    fn assertion_reports(
        &self,
        unit: &BoundUnit,
    ) -> Result<BTreeMap<BoundExpressionId, ConstantValueId>, FactQueryError> {
        structured_expressions(unit)
            .filter(|(_, expression)| expression.kind() == BoundStructuredExpressionKind::Assertion)
            .filter_map(|(id, expression)| match expression.operands() {
                [condition] => Some((id, *condition)),
                _ => None,
            })
            .map(|(id, condition)| {
                let condition = unit.view().expression(condition).expect("an assertion has its condition");

                let text = self.anchor_slice(condition.origin().source_anchor());

                Ok((
                    id,
                    self.intern_report(RunReportMessageRenderer::english().failed_assertion(text))?,
                ))
            })
            .collect()
    }

    /// Returns the reports of the asserted requirements without a message of the callable values
    /// that `selections` call, by the callable type and the condition. A declaration's
    /// requirements are checked through its own preconditions instead.
    fn erased_requirement_reports(
        &self,
        selections: &CheckedSemanticSelections,
        cancellation: &CancellationToken,
    ) -> Result<ErasedRequirementReports, FactQueryError> {
        let values = self.semantic_value_store()?;
        let mut reports = BTreeMap::new();

        for entry in selections.entries() {
            let SemanticSelection::Call(call) = entry.selection() else {
                continue;
            };

            if matches!(call.target(), BoundCallableTarget::Declaration(_)) {
                continue;
            }

            for requirement in call.phase_behaviors().invocation().predicate_requirements() {
                if requirement.assertion() != Some(None) {
                    continue;
                }

                let condition = requirement
                    .condition()
                    .expect("asserted callable requirement retains its checked condition");

                if let std::collections::btree_map::Entry::Vacant(report) =
                    reports.entry((call.callable_type(), condition))
                {
                    let parameters = parameter_names(values, call.callable_type());

                    let arguments = contract_argument_names(
                        call.receiver().is_some(),
                        explicit_parameters(&parameters, call.arguments().len()),
                    );

                    report.insert(self.failed_contract_report(
                        FailedContractClause::Requirement,
                        condition,
                        &arguments,
                        cancellation,
                    )?);
                }
            }
        }

        Ok(reports)
    }

    /// Returns the report of a failed check of a built-in operator on integers of the type `ty`.
    pub(super) fn integer_check_report(
        &self,
        checker: &crate::compilation::checker::CompilationCheckerContext<'_>,
        check: DiagnosticIntegerCheck,
        ty: TypeId,
    ) -> Result<ConstantValueId, FactQueryError> {
        let ty = bray_checker::diagnostic_type(checker, ty)?;

        self.intern_report(RunReportMessageRenderer::english().failed_integer_check(check, &ty))
    }

    /// Returns the report of a failed contract assertion without a message, which shows its condition `term` as
    /// diagnostics do. `arguments` names the callable inputs that the condition reads, receiver first.
    pub(super) fn failed_contract_report(
        &self,
        clause: FailedContractClause,
        term: ConstantTermId,
        arguments: &[Option<DiagnosticName>],
        cancellation: &CancellationToken,
    ) -> Result<ConstantValueId, FactQueryError> {
        let condition = bray_checker::portable_condition(&self.checker_context(cancellation)?, term, arguments)?;

        self.intern_report(RunReportMessageRenderer::english().failed_contract(clause, &condition))
    }

    fn intern_report(&self, text: String) -> Result<ConstantValueId, FactQueryError> {
        let string = self.compiler_known_type(bray_compiler_known::RepresentationRole::String)?;

        Ok(self
            .semantic_value_store()?
            .intern_constant_value(bray_symbols::ConstantValueData::new(
                string,
                bray_symbols::ConstantValueKind::string(text),
            ))?)
    }
}

fn structured_expressions(unit: &BoundUnit) -> impl Iterator<Item = (BoundExpressionId, &BoundStructuredExpression)> {
    unit.tree().expressions().filter_map(|(id, expression)| match expression {
        BoundExpression::Structured(expression) => Some((id, expression)),
        _ => None,
    })
}
