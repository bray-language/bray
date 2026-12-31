use std::collections::BTreeSet;

use bray_bound_tree::BoundUnitKey;
use bray_checker::ConstantCallTarget;
use bray_package_interface::{InterfaceConstantCallableBody, InterfaceConstantCode};
use bray_symbols::{AnySymbolId, CallableConstness, ConstantCode, ConstantTermData, SymbolGraph, TypeData};

use super::super::PackageInterfaceExportError;
use super::super::error::source_diagnostic_export_error;
use super::build::{exported_code, exported_declaration_identity};
use super::context::SemanticExporter;
use super::executable::{executable_template_family, executable_template_unit};
use crate::compilation::Compilation;

/// Returns the code inside the selected declarations that a constant evaluation in another package can run: the `const`
/// lambda expressions, and the constant expressions that wait for generic arguments in what is exported so far.
pub(super) fn nested_code_bodies(
    compilation: &Compilation,
    graph: &SymbolGraph,
    selected: &BTreeSet<AnySymbolId>,
    export: &mut SemanticExporter<'_>,
) -> Result<Vec<InterfaceConstantCallableBody>, PackageInterfaceExportError> {
    let mut bodies = NestedCodeBodies {
        compilation,
        exported: BTreeSet::new(),
        bodies: Vec::new(),
    };

    for symbol in selected.iter().copied() {
        let declaration = exported_declaration_identity(export, symbol)?;

        if let Some(root) = executable_template_unit(compilation, graph, symbol, &declaration)? {
            bodies.add_lambdas(export, symbol, &root)?;
        }
    }

    // The code of one constant expression can contain another one.
    loop {
        let waiting = export
            .constant_term_ids
            .keys()
            .filter_map(|(_, term)| match export.values.constant_term_data(*term) {
                ConstantTermData::Code(code) if !bodies.exported.contains(&(code.owner, code.ordinal)) => Some(*code),
                _ => None,
            })
            .collect::<Vec<_>>();

        if waiting.is_empty() {
            return Ok(bodies.bodies);
        }

        for code in waiting {
            if bodies.exported.insert((code.owner, code.ordinal))
                && let Some(unit) = compilation.constant_code_unit(&code)
            {
                bodies.add_lambdas(export, code.owner, &unit)?;
                bodies.bodies.push(nested_body(compilation, export, &code, unit)?);
            }
        }
    }
}

/// The nested code that is exported so far. Each piece of code is exported once.
struct NestedCodeBodies<'compilation> {
    compilation: &'compilation Compilation,
    exported: BTreeSet<(AnySymbolId, u32)>,
    bodies: Vec<InterfaceConstantCallableBody>,
}

impl NestedCodeBodies<'_> {
    /// Adds the `const` lambda expressions in the unit `root` of the declaration `symbol`, with what they require.
    fn add_lambdas(
        &mut self,
        export: &mut SemanticExporter<'_>,
        symbol: AnySymbolId,
        root: &BoundUnitKey,
    ) -> Result<(), PackageInterfaceExportError> {
        let compilation = self.compilation;
        let cancellation = &compilation.state.cancellation;
        let declaration = exported_declaration_identity(export, symbol)?;

        for unit in executable_template_family(compilation, root, &declaration)? {
            if unit.kind() != bray_bound_tree::BoundUnitKind::AnonymousCallable {
                continue;
            }

            let lambda = compilation
                .constant_code(&unit, cancellation)
                .map_err(super::super::fact_query_export_error)?;

            let TypeData::Callable(ty) = export.values.type_data(lambda.ty) else {
                panic!("a lambda expression has a callable type: {lambda:?}");
            };

            if ty.constness() != CallableConstness::Constant || !self.exported.insert((lambda.owner, lambda.ordinal)) {
                continue;
            }

            self.bodies.push(nested_body(compilation, export, &lambda, unit)?);

            let requirements = ty.phase_behaviors().invocation().predicate_requirements().len();

            for index in 0..requirements {
                let requirement = compilation
                    .constant_requirement_template(&ConstantCallTarget::Code(lambda), index, cancellation)
                    .map_err(super::super::fact_query_export_error)?;

                let Some(template) = requirement.value() else {
                    return Err(source_diagnostic_export_error(requirement.diagnostics())
                        .expect("missing checked requirement retains its source diagnostics"));
                };

                let code = InterfaceConstantCode::NestedRequirement {
                    code: lambda.ordinal,
                    index: u32::try_from(index).expect("a lambda expression has fewer conditions than source bytes"),
                };

                self.bodies.push(exported_code(export, lambda.owner, code, template)?);
            }
        }

        Ok(())
    }
}

fn nested_body(
    compilation: &Compilation,
    export: &mut SemanticExporter<'_>,
    code: &ConstantCode,
    unit: BoundUnitKey,
) -> Result<InterfaceConstantCallableBody, PackageInterfaceExportError> {
    let body = compilation
        .constant_body_template(unit, &compilation.state.cancellation)
        .map_err(super::super::fact_query_export_error)?;

    let Some(template) = body.value() else {
        return Err(source_diagnostic_export_error(body.diagnostics())
            .expect("missing checked constant body retains its source diagnostics"));
    };

    exported_code(
        export,
        code.owner,
        InterfaceConstantCode::Nested(code.ordinal),
        &template.template,
    )
}
