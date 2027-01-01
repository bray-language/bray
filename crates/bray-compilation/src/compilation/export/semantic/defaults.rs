use std::collections::BTreeSet;

use bray_package_interface::{
    InterfaceCheckedTemplate, InterfaceDeclarationTemplate, InterfaceTargetPropertyDependency,
};
use bray_symbols::{AnySymbolId, StaticStorageDuration, TargetDependency, TargetPropertyDependency};
use bray_target::TargetPropertyKind;

use super::super::PackageInterfaceExportError;
use crate::compilation::Compilation;

use super::context::SemanticExporter;
use super::declarations::ExportedDeclarations;

pub(super) fn target_dependencies(
    compilation: &Compilation,
    graph: &bray_symbols::SymbolGraph,
    selected: &BTreeSet<AnySymbolId>,
    export: &mut SemanticExporter<'_>,
) -> Result<Vec<InterfaceTargetPropertyDependency>, PackageInterfaceExportError> {
    let source_graph = compilation
        .product_source_graph()
        .map_err(super::super::fact_query_export_error)?;

    let exported_targets = compilation
        .exported_targets(selected.iter().copied(), &compilation.state.cancellation)
        .map_err(super::super::fact_query_export_error)?;

    let mut dependencies = Vec::new();

    for owner in selected.iter().copied() {
        if let Some(gate) = source_graph.symbol_contribution_gate(graph, owner) {
            for dependency in gate.dependencies() {
                dependencies.push(InterfaceTargetPropertyDependency::new(
                    export.symbol_reference(owner)?,
                    export.value(&TargetDependency::Property(*dependency))?,
                ));
            }
        }

        for input in exported_targets[&owner].as_slice() {
            dependencies.push(InterfaceTargetPropertyDependency::new(
                export.symbol_reference(owner)?,
                export.value(
                    &compilation
                        .target_dependency(*input)
                        .map_err(super::super::fact_query_export_error)?
                        .expect("the checking target answers the facts its results read"),
                )?,
            ));
        }

        let AnySymbolId::Static(declaration) = owner else {
            continue;
        };

        let template = compilation
            .static_instance_template(declaration)
            .map_err(super::super::fact_query_export_error)?;

        if template.diagnostics().has_errors() || template.value().duration() != StaticStorageDuration::ExactThread {
            continue;
        }

        let property = TargetPropertyKind::PlatformNativeThreads;

        let property_symbol = compilation
            .available_compiler_known_symbols()
            .provider()
            .target_property_symbol(property)
            .ok_or_else(|| {
                super::super::export_contract_error(
                    super::super::PackageInterfaceExportContract::MissingCompilerKnownTargetProperty,
                )
            })?;

        let value = compilation
            .target_property_value(property)
            .map_err(super::super::fact_query_export_error)?;

        dependencies.push(InterfaceTargetPropertyDependency::new(
            export.symbol_reference(owner)?,
            export.value(&TargetDependency::Property(TargetPropertyDependency::new(
                property_symbol,
                value,
            )))?,
        ));
    }

    dependencies.sort_unstable();
    dependencies.dedup();

    Ok(dependencies)
}

pub(super) fn push_declaration_template(
    export: &mut SemanticExporter<'_>,
    owner: AnySymbolId,
    ordinal: bray_symbols::SymbolOrdinal,
    template: InterfaceCheckedTemplate,
    semantics: &mut ExportedDeclarations,
) -> Result<(), PackageInterfaceExportError> {
    semantics.declaration_templates.push(InterfaceDeclarationTemplate::new(
        export.symbol_reference(owner)?,
        ordinal,
        template,
    ));

    Ok(())
}
