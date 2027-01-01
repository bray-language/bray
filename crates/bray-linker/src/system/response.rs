use std::ffi::OsString;
use std::path::{Path, PathBuf};

use super::{SystemLinkerConfiguration, SystemLinkerFamily};
use crate::command::{gnu_driver_options, linker_visible_path};
use crate::external_tool::{
    ResponseFileEncoding, ResponseFileEncodingError, encode_response_arguments, response_file_materialization_path,
    response_file_path, response_file_reference,
};
use crate::{
    ExternalToolInvocation, ExternalToolInvocationBuildError, ExternalToolResponseFile,
    ExternalToolResponseFileBuildError, LinkPlan, LinkShape,
};

/// Returns the invocation that a link of this shape continues, if its tool can start without the inputs of the link.
pub(super) fn invocation_ahead(
    configuration: &SystemLinkerConfiguration,
    shape: LinkShape<'_>,
) -> Option<ExternalToolInvocation> {
    if configuration.family() != SystemLinkerFamily::GnuCompiler {
        return None;
    }

    gnu_compiler_invocation(configuration, shape, &[]).ok()
}

/// The invocation of a GNU compiler driver whose linker reads the arguments of the link from its standard input.
///
/// The driver finds the startup files and the libraries of the system and starts the linker, both without an input of
/// the link.
fn gnu_compiler_invocation(
    configuration: &SystemLinkerConfiguration,
    shape: LinkShape<'_>,
    additional_environment: &[(OsString, OsString)],
) -> Result<ExternalToolInvocation, SystemLinkerInvocationBuildError> {
    let mut arguments = gnu_driver_options(shape, false);

    // The arguments of the link name the output. Without them, nothing may write the default output of the driver.
    arguments.extend(["-o", "/dev/null", "-Wl,@/dev/stdin"].map(OsString::from));

    invocation_with(
        configuration,
        arguments,
        configuration.current_directory(),
        additional_environment,
        Vec::new(),
    )
}

pub(super) fn invocation(
    configuration: &SystemLinkerConfiguration,
    plan: &LinkPlan,
    arguments: Vec<OsString>,
    additional_environment: &[(OsString, OsString)],
) -> Result<ExternalToolInvocation, SystemLinkerInvocationBuildError> {
    let current_directory = configuration.invocation_directory(plan);

    if configuration.family() == SystemLinkerFamily::GnuCompiler {
        let input = encode_arguments(&arguments, ResponseFileEncoding::Utf8)?;

        return Ok(
            gnu_compiler_invocation(configuration, plan.shape(), additional_environment)?.with_standard_input(input),
        );
    }

    let (arguments, response_files) = match configuration.family().response_file_encoding() {
        Some(encoding) => {
            let (response_file, reference_path) = response_file(plan, &arguments, encoding, current_directory)?;

            let reference = response_file_reference(linker_visible_path(&reference_path, current_directory));

            (vec![reference], vec![response_file])
        }
        None => (arguments, Vec::new()),
    };

    invocation_with(
        configuration,
        arguments,
        current_directory,
        additional_environment,
        response_files,
    )
}

fn invocation_with(
    configuration: &SystemLinkerConfiguration,
    arguments: Vec<OsString>,
    current_directory: Option<&Path>,
    additional_environment: &[(OsString, OsString)],
    response_files: Vec<ExternalToolResponseFile>,
) -> Result<ExternalToolInvocation, SystemLinkerInvocationBuildError> {
    // Each process request owns its configuration so the immutable driver can serve concurrent links.
    let environment = configuration.environment().iter().chain(additional_environment).cloned();

    ExternalToolInvocation::try_new(
        configuration.program(),
        arguments,
        environment,
        current_directory.map(Path::to_path_buf),
        response_files,
    )
    .map_err(SystemLinkerInvocationBuildError::Invocation)
}

fn response_file(
    plan: &LinkPlan,
    arguments: &[OsString],
    encoding: ResponseFileEncoding,
    current_directory: Option<&Path>,
) -> Result<(ExternalToolResponseFile, PathBuf), SystemLinkerInvocationBuildError> {
    let Some(primary_output) = plan.primary_output() else {
        return Err(SystemLinkerInvocationBuildError::MissingPrimaryOutput);
    };

    let reference_path = response_file_path(primary_output.destination().path(), ".bray-link.rsp");

    let materialization_path = response_file_materialization_path(&reference_path, current_directory);

    let contents = encode_arguments(arguments, encoding)?;

    let response_file = ExternalToolResponseFile::try_new(materialization_path, contents)
        .map_err(SystemLinkerInvocationBuildError::ResponseFile)?;

    Ok((response_file, reference_path))
}

fn encode_arguments(
    arguments: &[OsString],
    encoding: ResponseFileEncoding,
) -> Result<Vec<u8>, SystemLinkerInvocationBuildError> {
    encode_response_arguments(arguments, encoding).map_err(|error| match error {
        ResponseFileEncodingError::NonUnicodeArgument => SystemLinkerInvocationBuildError::NonUnicodeArgument,
        ResponseFileEncodingError::UnsupportedArgument => SystemLinkerInvocationBuildError::UnsupportedArgument,
    })
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum SystemLinkerInvocationBuildError {
    Invocation(ExternalToolInvocationBuildError),
    ResponseFile(ExternalToolResponseFileBuildError),
    MissingPrimaryOutput,
    NonUnicodeArgument,
    UnsupportedArgument,
}

#[cfg(test)]
mod tests {
    use std::ffi::{OsStr, OsString};
    use std::path::{Path, PathBuf};

    use super::{invocation, invocation_ahead};
    use crate::test_support::link_plan_with_driver;
    use crate::{
        LinkSearchPath, LinkSearchPathKind, LinkShape, LinkerDriverIdentity, LinkerDriverKind,
        SystemLinkerConfiguration, SystemLinkerFamily,
    };

    #[test]
    fn relative_response_files_materialize_under_the_child_working_directory() {
        let driver =
            LinkerDriverIdentity::try_new(LinkerDriverKind::System, "configured-system-linker", "1", "toolchain-1")
                .unwrap_or_else(|| panic!("test linker identity must be valid"));

        let plan = link_plan_with_driver(driver);

        let target = crate::LinkerTargetIdentity::try_new(
            plan.target().identity().clone(),
            plan.target().triple(),
            plan.target().architecture(),
            plan.target().object_format(),
        )
        .unwrap_or_else(|| panic!("test linker target must be valid"));

        let configuration = SystemLinkerConfiguration::try_new(
            SystemLinkerFamily::Gnu,
            target,
            "toolchain/system-linker",
            [],
            Some(PathBuf::from("toolchain")),
        )
        .unwrap_or_else(|error| panic!("test configuration must be valid: {error:?}"));

        let invocation = invocation(&configuration, &plan, vec![OsString::from("main.o")], &[])
            .unwrap_or_else(|error| panic!("test invocation must be valid: {error:?}"));

        assert_eq!(invocation.arguments(), [OsString::from("@application.stage.bray-link.rsp")]);

        assert_eq!(
            invocation.response_files()[0].path(),
            Path::new("toolchain/application.stage.bray-link.rsp")
        );
    }

    #[test]
    fn a_link_continues_the_tool_that_was_started_for_its_shape() {
        let driver =
            LinkerDriverIdentity::try_new(LinkerDriverKind::System, "configured-system-linker", "1", "toolchain-1")
                .unwrap_or_else(|| panic!("test linker identity must be valid"));

        let plan = link_plan_with_driver(driver);

        let target = crate::LinkerTargetIdentity::try_new(
            plan.target().identity().clone(),
            plan.target().triple(),
            plan.target().architecture(),
            plan.target().object_format(),
        )
        .unwrap_or_else(|| panic!("test linker target must be valid"));

        let configuration =
            SystemLinkerConfiguration::try_new(SystemLinkerFamily::GnuCompiler, target, "toolchain/clang", [], None)
                .unwrap_or_else(|error| panic!("test configuration must be valid: {error:?}"));

        let ahead = invocation_ahead(&configuration, plan.shape()).expect("the driver starts without inputs");

        let linked = invocation(&configuration, &plan, vec![OsString::from("main.o")], &[])
            .unwrap_or_else(|error| panic!("test invocation must be valid: {error:?}"));

        assert!(ahead.starts_like(&linked));
        assert_eq!(linked.standard_input(), Some(b"\"main.o\"\n".as_slice()));
        assert!(linked.response_files().is_empty());

        let search_path = LinkSearchPath::try_new(LinkSearchPathKind::Library, "libraries").expect("search path");

        let other = LinkShape {
            search_paths: std::slice::from_ref(&search_path),
            ..plan.shape()
        };

        let other = invocation_ahead(&configuration, other).expect("the driver starts without inputs");

        assert!(!other.starts_like(&linked));
    }

    #[test]
    fn response_file_references_are_single_native_arguments() {
        let path = OsStr::new("stage/output with spaces.bray-link.rsp");

        let reference = crate::external_tool::response_file_reference(std::path::Path::new(path));

        assert_eq!(reference, OsString::from("@stage/output with spaces.bray-link.rsp"));
    }
}
