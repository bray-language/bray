use bray_compilation::{Compilation, SelectedTarget, WorkerBudget};
use bray_project::load_standard_library_project_graph;
use bray_target::NativeTarget;

use super::error::BuildError;
use super::source::{LibraryPackage, library_packages};
use xtask::workspace;

pub(super) fn verify(mut arguments: impl Iterator<Item = String>) -> Result<(), BuildError> {
    if let Some(argument) = arguments.next() {
        return Err(BuildError::UnexpectedArgument(argument));
    }

    xtask::progress::run("Checking standard library OS bindings", || {
        crate::standard_library::os_bindings::verify()
    })
    .map_err(BuildError::OsBindings)?;

    xtask::progress::run("Checking standard library Unicode data", || {
        crate::standard_library::unicode::data::verify()
    })
    .map_err(BuildError::UnicodeData)?;

    xtask::progress::run(
        "Checking standard library and runtime source for every native target",
        verify_source_targets,
    )?;

    let directory = xtask::workspace::scratch_directory("bray-standard-library-verification-")
        .map_err(BuildError::TemporaryDirectory)?;

    xtask::progress::run("Verifying the standard library bundle", || {
        crate::standard_library::conformance::verify(directory.path())
    })
}

fn verify_source_targets() -> Result<(), BuildError> {
    let root = workspace::root().map_err(BuildError::Workspace)?;
    let source = root.join("standard-library");

    let graph =
        load_standard_library_project_graph(&source).map_err(|error| BuildError::Project(format!("{error:?}")))?;

    let packages = library_packages(&graph, &source)?;

    crate::standard_library::target::try_for_each_native_target(
        "standard library and runtime source",
        |target, selected| verify_source_target(&packages, target, selected),
    )
}

fn verify_source_target(
    packages: &[LibraryPackage<'_>],
    target: NativeTarget,
    selected: &SelectedTarget,
) -> Result<(), BuildError> {
    let failed = |error| BuildError::conformance("cross-target-source", format!("{}: {error}", target.as_str()));

    let native_links = crate::standard_library::os_bindings::native_links(selected.profile().identity())
        .map_err(BuildError::OsBindings)?;

    let mut library = Vec::new();

    for package in packages {
        let compilation = Compilation::load(super::source::request(
            package,
            &library,
            selected,
            WorkerBudget::default(),
            native_links.clone(),
        )?);

        let diagnostics = compilation.check_diagnostics();

        if !diagnostics.is_empty() {
            return Err(BuildError::compilation_failed(
                selected.profile().identity().clone(),
                "the source of the standard library must have no warnings".to_owned(),
                [diagnostics],
                compilation.sources(),
            ));
        }

        let name = format!("{}-{}", target.as_str(), package.product.identity().package().as_str());

        library.push(crate::standard_library::dependency_input(&compilation, &name).map_err(failed)?);
    }

    crate::standard_library::interoperability::audit_target_module(target, selected, &library)?;

    crate::runtime_artifact::check_source(target, selected, &library).map_err(failed)
}
