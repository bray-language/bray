//! Checks the declarations and bodies of one source.

use std::sync::Arc;

use bray_binder::SymbolQueryProvider;
use bray_bound_tree::BoundUnitKey;
use bray_diagnostics::DiagnosticBag;
use bray_source::SourceId;
use bray_symbols::{
    AnySymbolId, CallableContractsQuery, CallableSymbolId, ImplementationCoherenceQuery, ImplementationSymbolId,
    NamedTypeSymbolId, SymbolQueryRequest,
};

use super::unit::{UnitDiagnosticOrder, unit_order_key};
use crate::compilation::Compilation;
use crate::compilation::binder::binding_query_error;
use crate::fact::{CancellationToken, CompilationFactKey, FactQueryError};

/// A part of the check of one source that the check of the package asks for on its own.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub(crate) enum SourceCheckPart {
    /// Names, types, ownership and everything else that one declaration or body can get wrong.
    Declarations,
    /// What the declarations promise about their execution. It needs sources without syntax errors.
    Execution,
    /// Variables that nothing reads and parentheses that change nothing.
    UnneededCode,
}

/// The order in which a check reports what it finds. Each stage covers every source before the next one starts.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(in crate::compilation) enum CheckStage {
    Contracts,
    Signatures,
    Structures,
    Unions,
    DeclaredTypes,
    Statics,
    Traits,
    UnnamedImplementations,
    NamedImplementations,
    Units,
    ExecutionOfBodies,
    ExecutionOfDeclarations,
    UnneededCode,
}

/// What the check of one source found, by stage. A stage without a report is left out.
pub(in crate::compilation) type SourceCheck = Vec<(CheckStage, DiagnosticBag)>;

impl Compilation {
    /// Returns what one part of the check of a source finds.
    pub(in crate::compilation) fn source_check(
        &self,
        source: SourceId,
        part: SourceCheckPart,
        cancellation: &CancellationToken,
    ) -> Result<Arc<SourceCheck>, FactQueryError> {
        let cell = self.state.source_checks.cell((source, part));

        cell.get_or_compute(
            &self.state.fact_runtime,
            CompilationFactKey::SourceCheck(source, part),
            cancellation,
            || {
                let mut found = match part {
                    SourceCheckPart::Declarations => self.check_source_declarations(source, cancellation)?,
                    SourceCheckPart::Execution => self.check_source_execution(source, cancellation)?,
                    SourceCheckPart::UnneededCode => self.check_unneeded_code(source, cancellation)?,
                };

                found.retain(|(_, diagnostics)| !diagnostics.is_empty());
                found.sort_by_key(|(stage, _)| *stage);

                Ok(Arc::new(found))
            },
        )
        .map(Arc::clone)
    }

    /// Checks a part of every source and returns what it finds in the order of the stages and then of the sources.
    pub(in crate::compilation) fn check_sources(
        &self,
        part: SourceCheckPart,
        cancellation: &CancellationToken,
    ) -> Result<Vec<(CheckStage, DiagnosticBag)>, FactQueryError> {
        let mut sources = self.sources().iter().collect::<Vec<_>>();

        // A larger source usually takes longer. Starting it first keeps it from being the last one that runs.
        sources.sort_by_key(|source| std::cmp::Reverse(source.text().len()));

        let sources = sources.into_iter().map(|source| source.source_id()).collect::<Vec<_>>();

        let checks =
            self.check_each(&sources, cancellation, |source| self.source_check(*source, part, cancellation))?;

        let mut found = sources
            .iter()
            .zip(checks)
            // The bags share their reports with the results of the sources.
            .flat_map(|(source, check)| {
                let found = check.iter().map(|(stage, found)| (*stage, *source, found.clone()));

                found.collect::<Vec<_>>()
            })
            .collect::<Vec<_>>();

        found.sort_by_key(|(stage, source, _)| (*stage, *source));

        Ok(found.into_iter().map(|(stage, _, diagnostics)| (stage, diagnostics)).collect())
    }

    fn check_source_declarations(
        &self,
        source: SourceId,
        cancellation: &CancellationToken,
    ) -> Result<SourceCheck, FactQueryError> {
        let symbols = self.source_symbols(source)?;

        // The bodies need the types and signatures of the declarations, so these come first. A body that starts
        // earlier would only wait for them.
        //
        // Neighbors often need the same results, such as a type and the functions that take it. A thread that takes
        // several of them has to wait for other threads less often. The groups are still small enough that the threads
        // end at about the same time.
        let groups = symbols
            .chunks(symbols.len().div_ceil(16 * self.worker_budget().get()).max(1))
            .collect::<Vec<_>>();

        let declarations = self.check_each(&groups, cancellation, |group| {
            group
                .iter()
                .map(|declaration| self.check_declaration(*declaration, cancellation))
                .collect::<Result<Vec<_>, _>>()
        })?;

        let mut units = self.source_unit_keys(source)?;

        units.sort_by_cached_key(|unit| std::cmp::Reverse(self.text_span(unit.source().span()).range().len()));

        let mut checked_units = self
            .check_each(&units, cancellation, |unit| self.unit_family_diagnostics(unit, cancellation))?
            .into_iter()
            .flatten()
            .collect::<Vec<_>>();

        checked_units.sort_unstable_by(|(left, _), (right, _)| left.cmp(right));

        // The contracts of a callable need the check of its body.
        let callables = symbols
            .into_iter()
            .filter_map(CallableSymbolId::try_from_any)
            .collect::<Vec<_>>();

        let contracts = self.check_each(&callables, cancellation, |callable| {
            self.contract_diagnostics(*callable, cancellation)
        })?;

        let units = checked_units
            .into_iter()
            .flat_map(|(_, diagnostics)| diagnostics)
            .map(|diagnostics| (CheckStage::Units, diagnostics));

        let contracts = contracts.into_iter().map(|diagnostics| (CheckStage::Contracts, diagnostics));

        Ok(contracts
            .chain(declarations.into_iter().flatten().flatten())
            .chain(units)
            .collect())
    }

    /// Checks what a callable promises and requires.
    pub(super) fn contract_diagnostics(
        &self,
        callable: CallableSymbolId,
        cancellation: &CancellationToken,
    ) -> Result<DiagnosticBag, FactQueryError> {
        let contracts = self
            .binding_context(cancellation)?
            .resolve_symbol_query(SymbolQueryRequest::<CallableContractsQuery>::new(callable))
            .map_err(binding_query_error)?;

        // The check keeps the reports longer than the query keeps its result.
        Ok(contracts.diagnostics().clone())
    }

    /// Checks a unit and the units inside it. Each result has the place at which the check reports it.
    fn unit_family_diagnostics(
        &self,
        root: &BoundUnitKey,
        cancellation: &CancellationToken,
    ) -> Result<Vec<(UnitDiagnosticOrder, Vec<DiagnosticBag>)>, FactQueryError> {
        let mut found = Vec::new();

        // The list of the source keeps its own shared key.
        let mut pending = vec![unit_order_key(root.clone())];

        while let Some(order) = pending.pop() {
            cancellation.check()?;

            let (_, _, _, key) = &order;

            let (diagnostics, nested) = self.semantic_unit_diagnostic_work(key, cancellation)?;

            // The export of an interface reads them once more.
            if self.state.package_interface_export.is_none() {
                self.release_storage_results(key);
            }

            pending.extend(nested);
            found.push((order, diagnostics));
        }

        Ok(found)
    }

    /// Checks what a declaration writes outside its body, except for its contracts.
    pub(super) fn check_declaration(
        &self,
        declaration: AnySymbolId,
        cancellation: &CancellationToken,
    ) -> Result<SourceCheck, FactQueryError> {
        let mut found = vec![
            (
                CheckStage::DeclaredTypes,
                self.declared_type_diagnostics(declaration, cancellation)?,
            ),
            (
                CheckStage::DeclaredTypes,
                self.constraint_type_diagnostics(declaration, cancellation)?,
            ),
        ];

        if let Some(callable) = CallableSymbolId::try_from_any(declaration) {
            found.push((CheckStage::Signatures, self.signature_type_diagnostics(callable, cancellation)?));
        }

        let (stage, diagnostics) = match declaration {
            AnySymbolId::Struct(structure) => (
                CheckStage::Structures,
                self.named_type_diagnostics(structure.into(), cancellation)?,
            ),
            AnySymbolId::Union(union) => (CheckStage::Unions, self.named_type_diagnostics(union.into(), cancellation)?),
            AnySymbolId::TraitTypeFulfillment(member) => (
                CheckStage::DeclaredTypes,
                vec![self.type_member_cycle_diagnostics(member, cancellation)?],
            ),
            AnySymbolId::Static(declaration) => (
                CheckStage::Statics,
                vec![self.static_type_condition_diagnostics(declaration, cancellation)?],
            ),
            AnySymbolId::Trait(definition) => (
                CheckStage::Traits,
                vec![
                    self.declared_type_requirements(declaration, cancellation)?
                        .diagnostics()
                        .clone(),
                    self.restated_member_diagnostics(definition, cancellation)?,
                    self.total_method_diagnostics(definition, cancellation)?,
                ],
            ),
            AnySymbolId::UnnamedTraitImplementation(implementation) => (
                CheckStage::UnnamedImplementations,
                self.implementation_diagnostics(implementation.into(), cancellation)?,
            ),
            AnySymbolId::NamedTraitImplementation(implementation) => (
                CheckStage::NamedImplementations,
                self.implementation_diagnostics(implementation.into(), cancellation)?,
            ),
            _ => return Ok(found),
        };

        found.extend(diagnostics.into_iter().map(|diagnostics| (stage, diagnostics)));

        Ok(found)
    }

    fn named_type_diagnostics(
        &self,
        subject: NamedTypeSymbolId,
        cancellation: &CancellationToken,
    ) -> Result<Vec<DiagnosticBag>, FactQueryError> {
        Ok(vec![
            self.declared_type_representation(subject)?.diagnostics().clone(),
            self.declared_type_condition_diagnostics(subject, cancellation)?,
            self.field_type_diagnostics(subject, cancellation)?,
            self.type_cycle_diagnostics(subject, cancellation)?,
            self.declared_type_requirements(subject.into_any(), cancellation)?
                .diagnostics()
                .clone(),
            self.missing_part_diagnostics(subject, cancellation)?,
        ])
    }

    fn implementation_diagnostics(
        &self,
        implementation: ImplementationSymbolId,
        cancellation: &CancellationToken,
    ) -> Result<Vec<DiagnosticBag>, FactQueryError> {
        let coherence = self
            .binding_context(cancellation)?
            .resolve_symbol_query(SymbolQueryRequest::<ImplementationCoherenceQuery>::new(implementation))
            .map_err(binding_query_error)?;

        // The parser already reported a header without a trait.
        if coherence.diagnostics().has_errors() || coherence.value().trait_application().is_none() {
            return Ok(vec![coherence.diagnostics().clone()]);
        }

        let conformance = self.trait_implementation_conformance(implementation)?;
        let mut diagnostics = vec![conformance.diagnostics().clone()];

        // A trait's requirements can call functions that an implementation with errors lacks.
        if !conformance.diagnostics().has_errors() {
            diagnostics.push(self.implementation_requirement_diagnostics(implementation, cancellation)?);
        }

        Ok(diagnostics)
    }

    /// Checks what the declarations of a source, and its bodies, promise about their execution.
    fn check_source_execution(
        &self,
        source: SourceId,
        cancellation: &CancellationToken,
    ) -> Result<SourceCheck, FactQueryError> {
        let units = self.source_unit_keys(source)?;
        let declarations = self.product_source_graph()?.declarations().source_declarations(source);

        let units =
            self.check_each(&units, cancellation, |unit| self.execution_root_diagnostics(unit, cancellation))?;

        let declarations = self.check_each(declarations, cancellation, |declaration| {
            self.execution_declaration_diagnostics(declaration, cancellation)
        })?;

        let units = units.into_iter().map(|found| (CheckStage::ExecutionOfBodies, found));

        let declarations = declarations
            .into_iter()
            .map(|found| (CheckStage::ExecutionOfDeclarations, found));

        Ok(units.chain(declarations).collect())
    }

    /// Finds the variables that nothing reads, unless the source has an error. The name that an error is about can be the
    /// missing use of a variable.
    fn check_unneeded_code(
        &self,
        source: SourceId,
        cancellation: &CancellationToken,
    ) -> Result<SourceCheck, FactQueryError> {
        let is_parsed = self
            .source_unit_syntax(source)
            .is_some_and(|syntax| !syntax.diagnostics().has_errors());

        let declarations = self.source_check(source, SourceCheckPart::Declarations, cancellation)?;

        if !is_parsed || declarations.iter().any(|(_, found)| found.has_errors()) {
            return Ok(Vec::new());
        }

        let unneeded = self.unneeded_code_diagnostics(source, cancellation)?;

        Ok(vec![(CheckStage::UnneededCode, unneeded)])
    }

    fn source_symbols(&self, source: SourceId) -> Result<Vec<AnySymbolId>, FactQueryError> {
        let symbols = self.symbol_graph()?;
        let source_graph = self.product_source_graph()?;

        Ok(source_graph
            .declarations()
            .source_declarations(source)
            .iter()
            .filter_map(|declaration| symbols.symbol_for_declaration(declaration.id()))
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use bray_diagnostics::DiagnosticKind;
    use bray_source::SourceId;

    use super::SourceCheckPart;
    use crate::WorkerBudget;
    use crate::compilation::Compilation;
    use crate::fact::{CancellationToken, QueryPriority};
    use crate::test_support::{compilation_with_sources_and_worker_budget, diagnostic_kinds, source_inputs};

    const SHAPES: &str = "module app.shapes;\n\nstruct Shape\n{\n    size: i32;\n}\n";
    const OTHER: &str = "module app.other;\n\nfunc main()\n{\n    missing;\n}\n";

    const USER: &str = concat!(
        "module app.user;\n\nusing app.shapes;\n\n",
        "func size(shape: app.shapes.Shape) -> i32\n{\n    return shape.size;\n}\n",
    );

    #[test]
    fn an_edit_repeats_the_check_of_the_sources_that_it_affects() {
        let first = compilation(SHAPES, OTHER);

        let before = checks(&first);

        assert!(before[1].is_empty(), "{:?}", before[1]);

        let body = first.updated_sources(source_inputs(&[SHAPES, USER, &OTHER.replace("missing", "absent")]));
        let declaration = first.updated_sources(source_inputs(&[&SHAPES.replace("i32", "i64"), USER, OTHER]));

        assert_eq!(kept(&before, &body), [true, true, false]);
        assert_eq!(kept(&before, &declaration), [false, false, true]);
    }

    #[test]
    fn a_source_reports_the_errors_of_its_signatures_and_types() {
        let compilation = compilation(
            "module app.shapes;\n\nstruct Shape\n{\n    inner: Shape;\n}\n",
            "module app.other;\n\nfunc main(value: Missing) {}\n",
        );

        assert_eq!(served(&compilation, 0), [DiagnosticKind::CheckingRecursiveTypeRepresentation]);
        assert_eq!(served(&compilation, 2), [DiagnosticKind::BindingUnresolvedName]);
    }

    #[test]
    fn an_error_hides_the_unread_variables_of_its_own_source_only() {
        let compilation = compilation(
            "module app.shapes;\n\nfunc unread()\n{\n    let value: i32 = 1;\n}\n",
            "module app.other;\n\nfunc main()\n{\n    let value: i32 = 1;\n    missing;\n}\n",
        );

        assert_eq!(served(&compilation, 0), [DiagnosticKind::BindingUnreadVariable]);
        assert_eq!(served(&compilation, 2), [DiagnosticKind::BindingUnresolvedName]);
    }

    fn compilation(shapes: &str, other: &str) -> Compilation {
        compilation_with_sources_and_worker_budget(&[shapes, USER, other], WorkerBudget::serial())
    }

    fn checks(compilation: &Compilation) -> Vec<Arc<super::SourceCheck>> {
        // The check of the package asks for the checks of the sources.
        compilation.check_diagnostics();

        (0..3)
            .map(|source| {
                compilation
                    .source_check(SourceId::new(source), SourceCheckPart::Declarations, &CancellationToken::new())
                    .expect("the check of a source completes")
            })
            .collect()
    }

    fn kept(before: &[Arc<super::SourceCheck>], updated: &Compilation) -> Vec<bool> {
        before
            .iter()
            .zip(&checks(updated))
            .map(|(before, after)| Arc::ptr_eq(before, after))
            .collect()
    }

    fn served(compilation: &Compilation, source: u32) -> Vec<DiagnosticKind> {
        diagnostic_kinds(
            &compilation
                .semantic_diagnostics_for_source(
                    SourceId::new(source),
                    &CancellationToken::new(),
                    QueryPriority::Interactive,
                )
                .expect("the diagnostics of a source complete"),
        )
    }
}
