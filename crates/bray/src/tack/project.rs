use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use bray_diagnostics::{DiagnosticBag, DiagnosticProjectSelectionProblem};
use bray_project::{PackageRole, ProjectGraph, ProjectPackage, ProjectProduct, ProjectTarget};
use bray_symbols::{PackageIdentity, ProductIdentity, ProductKind};
use bray_target::{BuildTarget, NativeTarget};
use bray_tooling::CommandLineText;

use crate::tack::error::selection_diagnostics;
use crate::tack::model::TackSelection;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ProductSelectionKind {
    Any,
    Executable,
    Test,
}

#[derive(Clone, Debug)]
pub(crate) struct PlannedProduct {
    product: ProductIdentity,
    target_name: String,
    target: BuildTarget,
}

impl PlannedProduct {
    pub(crate) const fn package(&self) -> &PackageIdentity {
        self.product.package()
    }

    pub(crate) fn product_name(&self) -> &str {
        self.product.name()
    }

    pub(crate) const fn product_identity(&self) -> &ProductIdentity {
        &self.product
    }

    pub(crate) fn target_name(&self) -> &str {
        &self.target_name
    }

    pub(crate) const fn target(&self) -> BuildTarget {
        self.target
    }
}

pub(crate) fn select_products(
    graph: &ProjectGraph,
    selection: &TackSelection,
    kind: ProductSelectionKind,
    require_one: bool,
) -> Result<Vec<PlannedProduct>, DiagnosticBag> {
    let packages = select_packages(graph, selection.package.as_ref())?;
    let selected_target = select_target(graph, selection.target.as_ref())?;
    let mut products = Vec::new();

    for package in packages {
        for product in package.products() {
            if !product_matches(product, selection.product.as_ref(), kind) {
                continue;
            }

            let targets = match selected_target {
                // Test results name the test product but not its target.
                None if require_one || kind == ProductSelectionKind::Test => {
                    vec![target_for_this_computer(graph, product)?]
                }
                None => listed_targets(graph, product).collect(),
                Some(target) if product.targets().contains(&target.selection()) => vec![target],
                Some(target) => {
                    return Err(selection_diagnostics(
                        DiagnosticProjectSelectionProblem::ProductTargetUnavailable {
                            product: bray_diagnostics::DiagnosticName::of(&product.identity().local_name()),
                            target: bray_diagnostics::DiagnosticName::of(target),
                        },
                    ));
                }
            };

            products.extend(targets.into_iter().map(|target| PlannedProduct {
                product: product.identity().clone(),
                target_name: target.name().to_owned(),
                target: target.selection(),
            }));
        }
    }

    if products.is_empty() {
        return Err(selection_diagnostics(DiagnosticProjectSelectionProblem::NoMatchingSelection {
            package: selection.package.as_ref().map(bray_diagnostics::DiagnosticSnippet::of),
            product: selection.product.as_ref().map(bray_diagnostics::DiagnosticSnippet::of),
            target: selection.target.as_ref().map(bray_diagnostics::DiagnosticSnippet::of),
        }));
    }

    if require_one && products.len() != 1 {
        return Err(selection_diagnostics(
            DiagnosticProjectSelectionProblem::SingleProductRequired {
                actual: products.len().try_into().unwrap_or(u32::MAX),
            },
        ));
    }

    Ok(products)
}

pub(crate) fn root_source_files(graph: &ProjectGraph, workspace_root: &Path) -> Vec<PathBuf> {
    let mut files = BTreeSet::new();

    for package in graph.packages().iter().filter(|package| package.role() == PackageRole::Root) {
        for source_root in package.source_roots() {
            files.extend(source_root.sources().iter().map(|source| source.beneath(workspace_root)));
        }
    }

    files.into_iter().collect()
}

fn select_packages<'graph>(
    graph: &'graph ProjectGraph,
    selected: Option<&CommandLineText>,
) -> Result<Vec<&'graph ProjectPackage>, DiagnosticBag> {
    let Some(selected) = selected else {
        return Ok(graph
            .packages()
            .iter()
            .filter(|package| package.role() == PackageRole::Root)
            .collect());
    };

    let Some(identity) = PackageIdentity::try_new(selected.as_str()) else {
        return Err(selection_diagnostics(
            DiagnosticProjectSelectionProblem::InvalidPackageSelector(bray_diagnostics::DiagnosticSnippet::of(
                selected,
            )),
        ));
    };

    let Some(package) = graph.package(&identity) else {
        return Err(selection_diagnostics(DiagnosticProjectSelectionProblem::UnknownPackage(
            bray_diagnostics::DiagnosticSnippet::of(selected),
        )));
    };

    Ok(vec![package])
}

pub(crate) fn select_target<'graph>(
    graph: &'graph ProjectGraph,
    selected: Option<&CommandLineText>,
) -> Result<Option<&'graph ProjectTarget>, DiagnosticBag> {
    let Some(selected) = selected else {
        return Ok(None);
    };

    graph.target_named(selected.as_str()).map(Some).ok_or_else(|| {
        selection_diagnostics(DiagnosticProjectSelectionProblem::UnknownTarget(
            bray_diagnostics::DiagnosticSnippet::of(selected),
        ))
    })
}

fn product_matches(product: &ProjectProduct, selected: Option<&CommandLineText>, kind: ProductSelectionKind) -> bool {
    selected.is_none_or(|name| product.identity().name() == name.as_str())
        && match kind {
            ProductSelectionKind::Any => true,
            ProductSelectionKind::Executable => product.kind() == ProductKind::Executable,
            ProductSelectionKind::Test => product.kind() == ProductKind::Test,
        }
}

fn listed_targets<'graph>(
    graph: &'graph ProjectGraph,
    product: &ProjectProduct,
) -> impl Iterator<Item = &'graph ProjectTarget> {
    graph
        .targets()
        .iter()
        .filter(|target| product.targets().contains(&target.selection()))
}

/// Chooses the target of a command that takes one. A product for several systems is taken for this computer.
fn target_for_this_computer<'graph>(
    graph: &'graph ProjectGraph,
    product: &ProjectProduct,
) -> Result<&'graph ProjectTarget, DiagnosticBag> {
    let targets = listed_targets(graph, product).collect::<Vec<_>>();

    if let [target] = targets[..] {
        return Ok(target);
    }

    NativeTarget::current()
        .and_then(|system| ProjectTarget::for_system(targets.iter().copied(), system))
        .ok_or_else(|| {
            selection_diagnostics(DiagnosticProjectSelectionProblem::NoTargetForThisComputer {
                product: bray_diagnostics::DiagnosticName::of(&product.identity().local_name()),
                targets: targets.into_iter().map(bray_diagnostics::DiagnosticName::of).collect(),
            })
        })
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use bray_project::load_project_graph;

    use bray_diagnostics::DiagnosticKind;
    use bray_target::NativeTarget;

    use super::{ProductSelectionKind, select_products};
    use crate::tack::model::TackSelection;
    use crate::test_support::ProjectWorkspace;

    /// The basic workspace with a product for both systems.
    fn workspace_for(systems: [NativeTarget; 2]) -> ProjectWorkspace {
        let workspace = ProjectWorkspace::basic();

        let targets = systems
            .map(|system| format!(r#"{{"name": "{0}", "identity": "{0}"}}"#, system.as_str()))
            .join(",");

        workspace.replace(
            "bray-workspace.json",
            r#"{
                        "name": "native",
                        "identity": "x86_64-unknown-linux-gnu"
                    }"#,
            &targets,
        );

        workspace.replace("app/bray-package.json", r#""targets": ["native"],"#, "");

        workspace
    }

    /// Returns the systems other than this computer.
    fn other_systems() -> impl Iterator<Item = NativeTarget> {
        NativeTarget::ALL
            .into_iter()
            .filter(|system| Some(*system) != NativeTarget::current())
    }

    fn selected_targets(
        workspace: &ProjectWorkspace,
        target: Option<&str>,
        require_one: bool,
    ) -> Result<Vec<NativeTarget>, bray_diagnostics::DiagnosticBag> {
        let graph =
            load_project_graph(workspace.path()).unwrap_or_else(|error| panic!("workspace should load: {error:?}"));

        let selection = TackSelection {
            target: target.map(crate::test_support::command_line_text),
            ..TackSelection::default()
        };

        select_products(&graph, &selection, ProductSelectionKind::Any, require_one)
            .map(|products| products.iter().map(|product| product.target().native()).collect())
    }

    #[test]
    fn a_command_for_one_target_takes_this_computer() {
        let here = NativeTarget::current().expect("tests run on a supported system");
        let other = other_systems().next().expect("there is more than one system");
        let workspace = workspace_for([other, here]);

        assert_eq!(selected_targets(&workspace, None, true), Ok(vec![here]));
        assert_eq!(selected_targets(&workspace, Some(other.as_str()), true), Ok(vec![other]));

        let all = selected_targets(&workspace, None, false).expect("every target is selected");

        assert_eq!(all.len(), 2);
    }

    #[test]
    fn a_command_for_one_target_needs_a_choice_between_other_systems() {
        let mut others = other_systems();

        let [first, second] = [others.next(), others.next()].map(|other| other.expect("there are several systems"));

        let workspace = workspace_for([first, second]);

        let diagnostics = selected_targets(&workspace, None, true).expect_err("no target is this computer");

        bray_testing::assert_goal_state_diagnostic_kind(&diagnostics, DiagnosticKind::ProjectCommandSelectionInvalid);

        assert_eq!(selected_targets(&workspace, Some(second.as_str()), true), Ok(vec![second]));
    }

    #[test]
    fn selections_default_to_root_products_and_manifest_targets() {
        let workspace = ProjectWorkspace::basic();

        let graph =
            load_project_graph(workspace.path()).unwrap_or_else(|error| panic!("workspace should load: {error:?}"));

        let products = select_products(&graph, &TackSelection::default(), ProductSelectionKind::Any, false)
            .unwrap_or_else(|error| panic!("default selection should resolve: {error:?}"));

        assert_eq!(products.len(), 1);
        assert_eq!(products[0].package().as_str(), "example.application");
        assert_eq!(products[0].product_name(), "application");
        assert_eq!(products[0].target_name(), "native");
    }

    #[test]
    fn selections_do_not_discover_parent_workspaces() {
        let workspace = ProjectWorkspace::basic();
        let nested = workspace.path().join("app");

        assert!(bray_project::load_project_graph(Path::new(&nested)).is_err());
    }
}
