use std::collections::BTreeMap;

/// One ordered native test execution over a shared freshly built host.
#[derive(Clone, Debug, Eq, PartialEq)]
#[cfg_attr(feature = "serialization", derive(serde::Deserialize, serde::Serialize))]
#[cfg_attr(feature = "serialization", serde(deny_unknown_fields))]
pub struct TestBatchPlan {
    identity: String,
    filters: Vec<String>,
    maximum_concurrency: usize,
    timeout_milliseconds: Option<u64>,
}

impl TestBatchPlan {
    /// Creates one plan when its identity, filters, and worker count are valid.
    pub fn try_new(
        identity: impl Into<String>,
        filters: impl IntoIterator<Item = String>,
        maximum_concurrency: usize,
        timeout_milliseconds: Option<u64>,
    ) -> Result<Self, TestBatchPlanError> {
        let plan = Self {
            identity: identity.into(),
            filters: filters.into_iter().collect(),
            maximum_concurrency,
            timeout_milliseconds,
        };

        plan.validate()?;

        Ok(plan)
    }

    /// Returns the stable plan identity.
    pub fn identity(&self) -> &str {
        &self.identity
    }

    /// Returns ordered selection filters.
    pub fn filters(&self) -> &[String] {
        &self.filters
    }

    /// Returns the maximum runner concurrency.
    pub const fn maximum_concurrency(&self) -> usize {
        self.maximum_concurrency
    }

    /// Returns the per-test timeout in milliseconds when bounded.
    pub const fn timeout_milliseconds(&self) -> Option<u64> {
        self.timeout_milliseconds
    }

    fn validate(&self) -> Result<(), TestBatchPlanError> {
        if self.identity.is_empty() {
            return Err(TestBatchPlanError::EmptyIdentity);
        }

        if let Some(offset) = self
            .identity
            .bytes()
            .position(|byte| !(byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-'))
        {
            return Err(TestBatchPlanError::IdentityCharacter { offset });
        }

        if self.maximum_concurrency == 0 {
            return Err(TestBatchPlanError::NoWorkers);
        }

        for (filter, text) in self.filters.iter().enumerate() {
            if text.is_empty() {
                return Err(TestBatchPlanError::EmptyFilter { filter });
            }
        }

        Ok(())
    }
}

/// The exact rule that one test batch plan violates.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TestBatchPlanError {
    /// The plan identity is empty.
    EmptyIdentity,
    /// The plan identity has a byte other than a lowercase ASCII letter, digit, or `-` at this offset.
    IdentityCharacter {
        offset: usize,
    },
    /// The plan requests no execution workers.
    NoWorkers,
    /// The selection filter at this position is empty.
    EmptyFilter {
        filter: usize,
    },
}

/// Ordered execution plans sharing one freshly built set of test hosts.
#[derive(Clone, Debug, Eq, PartialEq)]
#[cfg_attr(feature = "serialization", derive(serde::Deserialize, serde::Serialize))]
#[cfg_attr(feature = "serialization", serde(deny_unknown_fields))]
pub struct TestBatchRequest {
    plans: Vec<TestBatchPlan>,
}

impl TestBatchRequest {
    /// Creates a nonempty batch with unique identities.
    pub fn try_new(plans: impl IntoIterator<Item = TestBatchPlan>) -> Result<Self, TestBatchRequestError> {
        let request = Self { plans: plans.into_iter().collect() };

        request.validate()?;

        Ok(request)
    }

    /// Validates data decoded at an external serialization boundary.
    pub fn validate(&self) -> Result<(), TestBatchRequestError> {
        let plans = &self.plans;

        if plans.is_empty() {
            return Err(TestBatchRequestError::NoPlans);
        }

        let mut identities = BTreeMap::new();

        for (index, plan) in plans.iter().enumerate() {
            plan.validate().map_err(|error| TestBatchRequestError::Plan { index, error })?;

            if let Some(&first) = identities.get(plan.identity()) {
                return Err(TestBatchRequestError::DuplicateIdentity { index, first });
            }

            identities.insert(plan.identity(), index);
        }

        Ok(())
    }

    /// Returns plans in execution order.
    pub fn plans(&self) -> &[TestBatchPlan] {
        &self.plans
    }
}

/// The exact rule that a test batch request violates.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TestBatchRequestError {
    /// The batch has no plans.
    NoPlans,
    /// The plan at this index is not valid.
    Plan {
        index: usize,
        error: TestBatchPlanError,
    },
    /// The plan at this index repeats the identity of an earlier plan.
    DuplicateIdentity {
        index: usize,
        first: usize,
    },
}

#[cfg(test)]
mod tests {
    use super::{TestBatchPlan, TestBatchPlanError, TestBatchRequest, TestBatchRequestError};

    #[test]
    fn batch_requests_require_valid_unique_ordered_plans() {
        let first = TestBatchPlan::try_new("sequential", [], 1, Some(1000))
            .unwrap_or_else(|error| panic!("first plan must be valid: {error:?}"));

        let second = TestBatchPlan::try_new("parallel", ["memory".to_owned()], 2, None)
            .unwrap_or_else(|error| panic!("second plan must be valid: {error:?}"));

        let batch = TestBatchRequest::try_new([first.clone(), second.clone()])
            .unwrap_or_else(|error| panic!("batch must be valid: {error:?}"));

        assert_eq!(batch.plans(), [first.clone(), second]);

        assert_eq!(
            TestBatchRequest::try_new([first.clone(), first]),
            Err(TestBatchRequestError::DuplicateIdentity { index: 1, first: 0 })
        );

        assert_eq!(TestBatchRequest::try_new([]), Err(TestBatchRequestError::NoPlans));
    }

    #[test]
    fn plan_construction_rejects_invalid_identities_filters_and_worker_counts() {
        assert_eq!(
            TestBatchPlan::try_new("Upper", [], 1, None),
            Err(TestBatchPlanError::IdentityCharacter { offset: 0 })
        );

        assert_eq!(TestBatchPlan::try_new("", [], 1, None), Err(TestBatchPlanError::EmptyIdentity));

        assert_eq!(
            TestBatchPlan::try_new("workers", [], 0, None),
            Err(TestBatchPlanError::NoWorkers)
        );

        assert_eq!(
            TestBatchPlan::try_new("empty-filter", ["x".to_owned(), String::new()], 1, None),
            Err(TestBatchPlanError::EmptyFilter { filter: 1 })
        );
    }
}
