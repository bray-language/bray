use std::sync::Arc;

use bray_declarations::{
    ChangedPieces, DeclarationTable, DeclarationTableResult, PieceReader, merge_declaration_chunks,
};
use bray_diagnostics::DiagnosticBag;
use bray_symbols::SymbolGraph;

use super::Compilation;
use super::source_graph::ProductSourceGraph;
use super::state::CompilationState;
use crate::fact::{
    ChangedTables, CompilationFactKey, DISCOVERY_READER, FactCell, FactQueryError, PRODUCT_READER, Survivors,
};

impl Compilation {
    /// Returns the merged declaration-discovery result for this compilation.
    pub fn declaration_table_result(&self) -> &DeclarationTableResult {
        let result = self.table_query(
            CompilationFactKey::DeclarationTable,
            &self.state.declaration_table_result,
            || self.merge_declarations(None),
        );

        self.depend_on_table(&CompilationFactKey::DeclarationTable);

        result
    }

    /// Returns the merged declaration table for this compilation.
    pub fn declaration_table(&self) -> &DeclarationTable {
        self.table_query(
            CompilationFactKey::DeclarationTable,
            &self.state.declaration_table_result,
            || self.merge_declarations(None),
        )
        .table()
    }

    /// Returns diagnostics produced by declaration discovery and merge.
    pub fn declaration_diagnostics(&self) -> &DiagnosticBag {
        self.declaration_table_result().diagnostics()
    }

    /// Returns the compilation-wide symbol graph.
    pub fn symbol_graph(&self) -> Result<&SymbolGraph, FactQueryError> {
        self.fallible_table_query(CompilationFactKey::SymbolGraph, &self.state.symbol_graph, || {
            self.build_symbol_graph(None)
        })
    }

    pub(in crate::compilation) fn discovery_symbol_graph(&self) -> Result<&SymbolGraph, FactQueryError> {
        self.fallible_table_query(
            CompilationFactKey::DiscoverySymbolGraph,
            &self.state.discovery_symbol_graph,
            || self.build_discovery_symbol_graph(None),
        )
    }

    /// Returns enabled source declarations for the selected product and target.
    pub fn product_source_graph(&self) -> Result<&ProductSourceGraph, FactQueryError> {
        self.fallible_table_query(CompilationFactKey::ProductSourceGraph, &self.state.product_source_graph, || {
            self.build_product_source_graph(None)
        })
    }

    /// Makes the current evaluation depend on every declaration and symbol of the product, for a result that comes from
    /// more of them than it has read itself.
    pub(in crate::compilation) fn depend_on_all_symbols(&self) -> Result<(), FactQueryError> {
        self.symbol_graph()?;
        self.depend_on_table(&CompilationFactKey::SymbolGraph);

        Ok(())
    }

    fn merge_declarations(&self, previous: Option<&DeclarationTable>) -> DeclarationTableResult {
        merge_declaration_chunks(self.declaration_chunks(), previous).observed(self.table_reader(DISCOVERY_READER))
    }

    fn build_symbol_graph(&self, previous: Option<&SymbolGraph>) -> Result<SymbolGraph, FactQueryError> {
        let declarations = self.product_source_graph()?.declarations();

        self.depend_on_table(&CompilationFactKey::ProductSourceGraph);

        self.build_graph(declarations, previous, PRODUCT_READER)
    }

    fn build_discovery_symbol_graph(&self, previous: Option<&SymbolGraph>) -> Result<SymbolGraph, FactQueryError> {
        let declarations = self.declaration_table_result().table();

        self.build_graph(declarations, previous, DISCOVERY_READER)
    }

    fn build_graph(
        &self,
        declarations: &DeclarationTable,
        previous: Option<&SymbolGraph>,
        reader: PieceReader,
    ) -> Result<SymbolGraph, FactQueryError> {
        let provider = Arc::clone(self.compiler_known_provider());

        // The graph owns the Arc-backed package identity after compilation retains its input.
        SymbolGraph::build_source_with_provider(
            self.package_identity().clone(),
            declarations,
            |source| self.expect_surface_syntax(source),
            provider,
            previous,
        )
        .map(|graph| graph.observed(self.table_reader(reader)))
        .map_err(FactQueryError::from)
    }

    pub(in crate::compilation) fn table_reader(&self, reader: PieceReader) -> PieceReader {
        self.state.fact_runtime.piece_reader(reader)
    }

    /// Computes a table or returns the published one. The evaluation that asks depends on what it reads from it.
    fn table_query<'a, T>(
        &self,
        key: CompilationFactKey,
        cache: &'a FactCell<T>,
        compute: impl FnOnce() -> T + Send,
    ) -> &'a T
    where
        T: Send + Sync + 'static,
    {
        if let Some(value) = cache.get_if_published(&key) {
            return value;
        }

        self.evaluate_query(key, cache, compute)
    }

    fn fallible_table_query<'a, T>(
        &self,
        key: CompilationFactKey,
        cache: &'a FactCell<Result<T, FactQueryError>>,
        compute: impl FnOnce() -> Result<T, FactQueryError> + Send,
    ) -> Result<&'a T, FactQueryError>
    where
        T: Send + Sync + 'static,
    {
        self.table_query(key.clone(), cache, compute).as_ref().map_err(|error| {
            // An error has no pieces, so the evaluation depends on the whole.
            self.depend_on_table(&key);

            error.clone()
        })
    }

    pub(in crate::compilation) fn depend_on_table(&self, key: &CompilationFactKey) {
        self.state
            .fact_runtime
            .record_frozen_fact(key)
            .unwrap_or_else(|error| panic!("recording a dependency on {key:?} must succeed: {error:?}"));
    }

    /// Builds the tables that an edit changes again, so that they continue the numbers of the previous ones, and drops
    /// the survivors that have read something else than they would read now.
    pub(in crate::compilation) fn continue_tables(&mut self, previous: &CompilationState) {
        let survivors = self.survivors();

        if let Some(before) = previous.declaration_table_result.get()
            && !previous.declaration_table_result.is_survivor(&survivors)
        {
            let mut changes = ChangedPieces::default();

            let current = self.table_query(
                CompilationFactKey::DeclarationTable,
                &self.state.declaration_table_result,
                || self.merge_declarations(Some(before.table())),
            );

            current.table().compare(before.table(), &mut changes);

            let changes = match previous.discovery_symbol_graph.get() {
                None => Some(changes),
                Some(before) => {
                    let before = before.as_ref().ok();

                    self.fallible_table_query(
                        CompilationFactKey::DiscoverySymbolGraph,
                        &self.state.discovery_symbol_graph,
                        || self.build_discovery_symbol_graph(before),
                    )
                    .ok()
                    .zip(before)
                    .map(|(current, before)| {
                        current.compare(before, &mut changes);

                        changes
                    })
                }
            };

            self.unique_state()
                .fact_runtime
                .drop_readers(ChangedTables::Discovery(changes.as_ref()));
        }

        let survivors = self.survivors();

        // A condition of a module reads the first tables, and the product consists of the modules whose conditions hold.
        self.unique_state().module_contribution_gates = previous.module_contribution_gates.updated(&survivors);

        // A condition of a module can change without a declaration.
        if let Some(before) = previous.product_source_graph.get()
            && !previous.product_source_graph.is_survivor(&survivors)
        {
            let mut changes = ChangedPieces::default();
            let before = before.as_ref().ok();

            let current = self
                .fallible_table_query(CompilationFactKey::ProductSourceGraph, &self.state.product_source_graph, || {
                    self.build_product_source_graph(before)
                })
                .ok();

            let is_comparable = current.zip(before).is_some_and(|(current, before)| {
                current.compare(before, &mut changes);

                let Some(before) = previous.symbol_graph.get() else {
                    return true;
                };

                let before = before.as_ref().ok();

                self.fallible_table_query(CompilationFactKey::SymbolGraph, &self.state.symbol_graph, || {
                    self.build_symbol_graph(before)
                })
                .ok()
                .zip(before)
                .is_some_and(|(current, before)| {
                    current.compare(before, &mut changes);

                    true
                })
            });

            self.unique_state()
                .fact_runtime
                .drop_readers(ChangedTables::Product(is_comparable.then_some(&changes)));
        }
    }

    /// Returns which facts of the previous snapshot hold in this one, which an update still makes.
    pub(in crate::compilation) fn survivors(&mut self) -> Survivors {
        // The runtime can drop more of them, so this is the state of now.
        self.unique_state().fact_runtime.survivors().clone()
    }
}
