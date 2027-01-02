use std::fs;
use std::path::Path;

use bray_project::ProjectGraph;
use bray_target::{NativeTarget, TargetOutputKind};
use bray_test_protocol::TestBatchRequest;

use super::api::require_stream;
use super::batch::{parse_batch_report, run_test_batch, test_batch_plan, test_batch_request};
use super::driver::source_inventory;
use super::messages::audit_messages;
use super::outcome_cases::{OUTCOME_CASES, OutcomeCase, OutcomeExpectation};
use super::workspace::{product_catalog, product_output, read_artifact};
use crate::native_test_report::{NativeOutcome, NativeTestReport};
use crate::standard_library::command::BuildError;
use crate::standard_library::test_catalog::VerifiedTestCatalog;

/// The file that declares the tests of this audit.
pub(super) const OUTCOME_SOURCE: &str = "std/tests/outcomes/outcomes.bray";
const OUTCOME_PRODUCT: &str = "outcomes";

pub(super) fn audit_outcomes(
    root: &Path,
    workspace: &Path,
    toolchain: &Path,
    target: NativeTarget,
    profile_output: Option<&Path>,
    graph: &ProjectGraph,
) -> Result<(), BuildError> {
    let source = source_inventory(root, graph, OUTCOME_PRODUCT, target)?;

    let request = outcome_batch_request()?;

    let output = run_test_batch(
        root,
        workspace,
        toolchain,
        target,
        OUTCOME_PRODUCT,
        &request,
        profile_output,
        "outcomes",
        false,
    )?;

    if output.status.success() {
        return Err(BuildError::conformance(
            "native outcomes",
            "the failing outcome batch unexpectedly succeeded",
        ));
    }

    let batch = parse_batch_report("native outcomes", &output, &request)?;

    let bytes = read_artifact(&product_catalog(workspace, target, OUTCOME_PRODUCT)?)?;

    require_catalog_separation(&bytes)?;

    let catalog = source.verify(&bytes)?;
    let covered = outcome_plan_identities(&catalog)?;

    for (&case, identity) in OUTCOME_CASES.iter().zip(&covered) {
        let report = batch.report(case.plan_identity)?;

        catalog.require_report(case.plan_identity, report, std::slice::from_ref(identity))?;
        audit_outcome(report, case, workspace)?;
    }

    // The position in the catalog selects the test.
    let entry = catalog
        .identities()
        .iter()
        .position(|identity| identity.ends_with("timeout_observes_cancellation"))
        .ok_or_else(|| BuildError::conformance("native outcomes", "no test waits for its cancellation"))?;

    let executable = product_output(workspace, target, OUTCOME_PRODUCT, TargetOutputKind::Executable)?;

    audit_messages(&executable, workspace, entry)
}

pub(in crate::standard_library) fn outcome_plan_identities(
    catalog: &VerifiedTestCatalog,
) -> Result<Vec<&str>, BuildError> {
    let mut identities = Vec::new();

    for case in OUTCOME_CASES {
        identities.extend(catalog.focused(&[&format!(
            "bray.standard_library_tests.outcomes.{}",
            case.test_identity
        )])?);
    }

    catalog.require_plan_coverage(&identities)?;

    Ok(identities)
}

fn outcome_batch_request() -> Result<TestBatchRequest, BuildError> {
    let plans = OUTCOME_CASES
        .iter()
        .map(|case| test_batch_plan(case.plan_identity, [case.test_identity], 1, case.timed.then_some(100)))
        .collect::<Result<Vec<_>, _>>()?;

    test_batch_request(plans)
}

fn audit_outcome(report: &NativeTestReport, case: OutcomeCase, workspace: &Path) -> Result<(), BuildError> {
    if report.summary.passed != 0 || report.summary.failed != 1 {
        return Err(BuildError::conformance(
            "native outcomes",
            format!("{} did not report one failed test", case.test_identity),
        ));
    }

    let results = &report.products[0].tests;

    let [test] = results.as_slice() else {
        return Err(BuildError::conformance(
            "native outcomes",
            format!("{} did not produce one result", case.test_identity),
        ));
    };

    case.expectation.validate(case.test_identity, &test.outcome)?;

    if let (OutcomeExpectation::Explicit { message }, NativeOutcome::ExplicitFailure { source: Some(source), .. }) =
        (case.expectation, &test.outcome)
    {
        audit_explicit_source(workspace, case.test_identity, message, source)?;
    }

    require_stream(case.plan_identity, &test.identity, "stdout", &test.stdout, case.stdout)?;

    require_stream(case.plan_identity, &test.identity, "stderr", &test.stderr, case.stderr)
}

fn audit_explicit_source(
    workspace: &Path,
    identity: &str,
    message: &str,
    source: &crate::native_test_report::NativeSourcePosition,
) -> Result<(), BuildError> {
    let literal = format!("&\"{message}\"");

    let (source_path, argument) = match identity {
        "explicit_failure" => (OUTCOME_SOURCE, literal.as_str()),
        // These failures show values, so the library puts their messages together.
        "assert_ok_rejects_an_error" | "assert_equal_shows_both_values" => (
            "std/src/testing/values.bray",
            r#"&f"{start}{first}{middle}{second}".to_string()"#,
        ),
        _ => ("std/src/testing/outcomes.bray", literal.as_str()),
    };

    let source_file = workspace.join(source_path);
    let contents = fs::read_to_string(&source_file).map_err(|error| BuildError::read(&source_file, error))?;

    let is_fail_call = is_fail_call_at(&contents, source.line, source.column, argument);

    if source.file != source_path || !is_fail_call {
        return Err(BuildError::conformance(
            "native outcomes",
            format!("{identity} did not resolve to a fail call of {source_path}: {source:?}"),
        ));
    }

    Ok(())
}

fn require_catalog_separation(bytes: &[u8]) -> Result<(), BuildError> {
    for source_message in [
        "expected assertion failure",
        "expected explicit failure",
        "expected panic",
    ] {
        if bytes
            .windows(source_message.len())
            .any(|window| window == source_message.as_bytes())
        {
            return Err(BuildError::conformance(
                "catalog metadata",
                format!("catalog contains source body text {source_message:?}"),
            ));
        }
    }

    Ok(())
}

/// Returns whether a `fail` call with this argument starts at a position that counts from one, including a qualified
/// callee path such as `std.testing.`.
fn is_fail_call_at(contents: &str, line: u32, column: u32, argument: &str) -> bool {
    let call = (line as usize)
        .checked_sub(1)
        .and_then(|line| contents.lines().nth(line))
        .zip((column as usize).checked_sub(1))
        .and_then(|(line, column)| line.get(column..));

    let Some((callee_path, _)) = call.and_then(|call| call.split_once(&format!("fail({argument})"))) else {
        return false;
    };

    callee_path.is_empty()
        || callee_path.ends_with('.')
            && callee_path
                .chars()
                .all(|character| character == '.' || character == '_' || character.is_alphanumeric())
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_fail_call_starts_at_its_name_or_at_its_qualified_path() {
        let contents = "{\n    let _ = std.testing.fail(&\"stop\");\n}\n";

        assert!(super::is_fail_call_at(contents, 2, 13, "&\"stop\""));
        assert!(super::is_fail_call_at(contents, 2, 25, "&\"stop\""));
        assert!(!super::is_fail_call_at(contents, 2, 5, "&\"stop\""));
        assert!(!super::is_fail_call_at(contents, 2, 26, "&\"stop\""));
        assert!(!super::is_fail_call_at(contents, 1, 1, "&\"stop\""));
        assert!(!super::is_fail_call_at(contents, 2, 13, "&\"other\""));
    }

    #[test]
    fn outcome_batch_uses_portable_plan_identities_and_exact_source_filters() {
        let request =
            super::outcome_batch_request().unwrap_or_else(|error| panic!("outcome batch must build: {error:?}"));

        assert_eq!(request.plans().len(), super::OUTCOME_CASES.len());

        for (plan, case) in request.plans().iter().zip(super::OUTCOME_CASES) {
            assert_eq!(plan.identity(), case.plan_identity);
            assert_eq!(plan.filters(), [case.test_identity]);
        }
    }
}
