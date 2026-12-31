use bray_bound_tree::BoundExpressionId;
use bray_symbols::{TargetInput, TargetInputs};

use super::diagnostic::{ConstantDiagnostic, ConstantLimitKind};
use super::{ConstantTermInput, term::TermFailure};

/// The steps of starting the evaluation of a function's body and keeping its result. It takes about as much time and
/// memory as this many others.
pub(super) const BODY_STEPS: usize = 100;

/// Deterministic resource limits for one constant-evaluation request.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct ConstantEvaluationLimits {
    steps: u64,
    integer_bits: u32,
    call_depth: u32,
}

/// Deterministic cumulative work and target inputs of one constant evaluation.
#[derive(Clone, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct ConstantEvaluationUsage {
    steps: u64,
    targets: TargetInputs,
}

impl ConstantEvaluationUsage {
    /// Creates the usage of an evaluation that takes `steps` and reads these target facts.
    pub const fn new(steps: u64, targets: TargetInputs) -> Self {
        Self { steps, targets }
    }

    /// Returns the number of evaluated operations and of values that were built from others.
    pub const fn steps(&self) -> u64 {
        self.steps
    }

    /// Returns the target facts that the evaluation read.
    pub const fn targets(&self) -> &TargetInputs {
        &self.targets
    }
}

impl ConstantEvaluationLimits {
    /// Uses an explicit maximum number of steps.
    pub const fn with_steps(mut self, steps: u64) -> Self {
        self.steps = steps;

        self
    }

    /// Uses an explicit maximum bit size for one exact integer result.
    pub const fn with_integer_bits(mut self, integer_bits: u32) -> Self {
        self.integer_bits = integer_bits;

        self
    }

    /// Uses an explicit maximum nested constant-call depth.
    pub const fn with_call_depth(mut self, call_depth: u32) -> Self {
        self.call_depth = call_depth;

        self
    }

    /// Returns the maximum number of evaluated operations and of values that are built from others.
    pub const fn steps(self) -> u64 {
        self.steps
    }

    /// Returns the maximum bit size of one exact integer result.
    pub const fn integer_bits(self) -> u32 {
        self.integer_bits
    }

    /// Returns the maximum nested constant-call depth.
    pub const fn call_depth(self) -> u32 {
        self.call_depth
    }

    /// Returns the limits of an evaluation that this one needs. It may take all steps itself, so its result doesn't
    /// depend on what needs it, and equal evaluations are done once. The steps count for this evaluation afterwards.
    pub(super) const fn nested_call(self) -> Option<Self> {
        match self.call_depth.checked_sub(1) {
            Some(call_depth) => Some(self.with_call_depth(call_depth)),
            None => None,
        }
    }
}

impl Default for ConstantEvaluationLimits {
    fn default() -> Self {
        Self {
            // A constant function always ends, but nothing else bounds its time and memory. This many steps take about 15
            // seconds and 2 GB. Filling a table takes about 30 of them for each element.
            steps: 100_000_000,
            // A short expression such as `1 << (1 << 60)` can state an exact integer that no memory holds.
            integer_bits: 16 * 1024 * 1024,
            // A nested call takes space on the stack of the compiler.
            call_depth: 1_024,
        }
    }
}

pub(super) struct EvaluationBudget {
    remaining_steps: u64,
    maximum_steps: u64,
    targets: TargetInputs,
    pointer_width: std::cell::Cell<Option<TargetInput>>,
}

impl EvaluationBudget {
    pub(super) fn new<Upstream>(input: &ConstantTermInput<'_, Upstream>) -> Self {
        Self::from_limits(input.limits())
    }

    pub(super) const fn from_limits(limits: ConstantEvaluationLimits) -> Self {
        Self {
            remaining_steps: limits.steps(),
            maximum_steps: limits.steps(),
            targets: TargetInputs::EMPTY,
            pointer_width: std::cell::Cell::new(None),
        }
    }

    pub(super) fn charge_steps(&mut self, expression: BoundExpressionId, count: usize) -> Result<(), TermFailure> {
        self.try_charge_steps(count)
            .map_err(|diagnostic| TermFailure::Source { expression, diagnostic })
    }

    /// Charges the evaluation of operations, or the parts of a value that is built from others.
    pub(super) fn try_charge_steps(&mut self, count: usize) -> Result<(), ConstantDiagnostic> {
        self.charge(u64::try_from(count).expect("a number of steps fits u64"))
    }

    /// Charges a nested evaluation.
    pub(super) fn try_charge_usage(&mut self, usage: &ConstantEvaluationUsage) -> Result<(), ConstantDiagnostic> {
        self.targets = self.targets.union(usage.targets());

        self.charge(usage.steps())
    }

    fn charge(&mut self, steps: u64) -> Result<(), ConstantDiagnostic> {
        self.remaining_steps = self.remaining_steps.checked_sub(steps).ok_or_else(|| {
            let actual = (self.maximum_steps - self.remaining_steps).saturating_add(steps);

            ConstantDiagnostic::Limit {
                resource: ConstantLimitKind::EvaluationSteps,
                actual,
                maximum: self.maximum_steps,
            }
        })?;

        Ok(())
    }

    /// Returns the selected pointer width and records that the evaluation read it.
    pub(super) fn pointer_width_bits<C>(&self, context: &C) -> std::num::NonZeroU16
    where
        C: crate::CheckerRequestContext + ?Sized,
    {
        let property = context
            .available_compiler_known_symbols()
            .provider()
            .target_property_symbol(bray_target::TargetPropertyKind::PointerBits);

        if let Some(property) = property {
            self.pointer_width.set(Some(TargetInput::Property(property)));
        }

        context.selected_target().machine().pointer_width_bits()
    }

    pub(super) fn usage(&self, limits: ConstantEvaluationLimits) -> ConstantEvaluationUsage {
        let targets = match self.pointer_width.get() {
            Some(input) => self.targets.union(&TargetInputs::new([input])),
            None => self.targets.clone(),
        };

        ConstantEvaluationUsage::new(limits.steps - self.remaining_steps, targets)
    }
}

#[cfg(test)]
mod tests {
    use bray_symbols::TargetInputs;

    use super::{ConstantEvaluationLimits, ConstantEvaluationUsage, EvaluationBudget};
    use crate::constant::diagnostic::{ConstantDiagnostic, ConstantLimitKind};

    #[test]
    fn a_nested_evaluation_may_take_all_steps_and_counts_for_the_outer_one() {
        let limits = ConstantEvaluationLimits::default().with_steps(8).with_call_depth(1);

        let nested = limits.nested_call().expect("one nested call is possible");

        assert_eq!(nested, limits.with_call_depth(0));
        assert_eq!(nested.nested_call(), None);

        let mut budget = EvaluationBudget::from_limits(limits);
        let usage = ConstantEvaluationUsage::new(5, TargetInputs::EMPTY);

        assert_eq!(budget.try_charge_usage(&usage), Ok(()));

        assert_eq!(
            budget.try_charge_usage(&usage),
            Err(ConstantDiagnostic::Limit {
                resource: ConstantLimitKind::EvaluationSteps,
                actual: 10,
                maximum: 8
            })
        );
    }
}
