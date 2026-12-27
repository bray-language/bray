use std::path::Path;

use bray_base::Cancellation;
use bray_diagnostics::DiagnosticBag;

use super::SystemLinkerConfiguration;
use crate::command::linker_visible_path;
use crate::outcome::failed_outcome;
use crate::{ExternalToolHost, ExternalToolInvocation, LinkFailure, LinkOutcome, LinkPlan, LinkedArtifactKind};

/// Collects the debug information of the linked objects into the companion of the plan, if it has one.
///
/// An Apple linker leaves the debug information in the objects. They exist only until the staged link ends. The result is
/// the outcome of the whole link when this step doesn't complete.
pub(super) fn link_debug_information(
    program: &Path,
    configuration: &SystemLinkerConfiguration,
    plan: &LinkPlan,
    host: &dyn ExternalToolHost,
    cancellation: &dyn Cancellation,
) -> Option<LinkOutcome> {
    let product = plan.primary_output()?;

    let companion = plan
        .outputs()
        .iter()
        .find(|output| output.kind() == LinkedArtifactKind::DebugCompanion)?;

    // The product names its objects relative to the directory of the link.
    let directory = configuration.invocation_directory(plan);
    let product = linker_visible_path(product.destination().path(), directory);
    let companion = linker_visible_path(companion.destination().path(), directory);

    let invocation = ExternalToolInvocation::try_new(
        program,
        [
            "--flat".into(),
            product.into(),
            "-o".into(),
            companion.into(),
        ],
        configuration.environment().iter().cloned(),
        directory.map(Path::to_path_buf),
        [],
    )
    .unwrap_or_else(|error| panic!("the configuration must hold a valid debug linker and directory: {error:?}"));

    let output = match host.run(&invocation, cancellation) {
        Ok(output) => output,
        Err(error) => return Some(LinkOutcome::from_external_tool_failure(plan, error)),
    };

    if cancellation.is_cancelled() {
        return Some(LinkOutcome::cancelled(DiagnosticBag::new()));
    }

    (!output.success()).then(|| failed_outcome(plan, LinkFailure::ToolExit(output)))
}
