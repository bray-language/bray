use std::sync::Arc;

use bray_declarations::SyntaxAnchor;
use bray_source::{SourceId, SourceInput, SourceStore};
#[cfg(test)]
use bray_symbols::ImportedInterfaceId;

use super::Compilation;
use super::source_edit::{edited_sources, replace_edited_syntax};
use super::state::CompilationState;
#[cfg(test)]
use crate::fact::CompilationFactKey;
use crate::fact::{FactCell, SourceEdit, Survivors};
use crate::request::CompilationRequest;

impl Compilation {
    /// Creates an immutable compilation snapshot from a revised request.
    ///
    /// The current snapshot remains independently usable after the revised
    /// snapshot is created.
    pub fn updated(&self, request: CompilationRequest) -> Self {
        let mut updated = Self::load_inner(request, self.state.codegen.clone(), Some(&self.state.sources));

        if self.state.package_identity != updated.state.package_identity
            || !self.state.fact_runtime.has_reusable_results()
        {
            return updated;
        }

        reuse_syntax_and_tables(&self.state, updated.unique_state());

        updated.continue_tables(&self.state);
        updated.state.fact_runtime.profile_reuse(&self.state.fact_runtime);

        let survivors = updated.survivors();

        reuse_results(&self.state, updated.unique_state(), &survivors);

        updated
    }

    /// Returns the state of a snapshot that an update still makes.
    pub(in crate::compilation) fn unique_state(&mut self) -> &mut CompilationState {
        Arc::get_mut(&mut self.state).expect("nothing else uses a snapshot that an update still makes")
    }

    /// Creates a revised snapshot with replacement source inputs.
    ///
    /// Package, target, dependency-interface, and export inputs remain unchanged.
    /// The current snapshot remains independently usable.
    pub fn updated_sources(&self, sources: Vec<SourceInput>) -> Self {
        self.updated(self.revised_request(sources))
    }

    fn revised_request(&self, sources: Vec<SourceInput>) -> CompilationRequest {
        // The resolver of a standard library root adds the packages of the toolchain again. A package below that root
        // names them as ordinary dependencies.
        let has_resolver = self.state.standard_library.is_some();

        let mut request =
            CompilationRequest::with_options(self.state.package_identity.clone(), sources, self.state.options.clone())
                .with_dependency_interfaces(
                    self.state
                        .dependency_interfaces
                        .iter()
                        .filter(|input| !has_resolver || !input.is_standard_library())
                        .cloned(),
                );

        if self.state.package_source_authority.is_standard_library() {
            request = request.with_standard_library_source_authority();
        }

        // Revised snapshots retain explicit immutable roots, not resolver cache state.
        if let Some(resolver) = self.state.standard_library.as_ref() {
            request = request.with_standard_library_root(resolver.root().clone());
        }

        if let Some(export) = self.state.package_interface_export.clone() {
            request = request.with_package_interface_export(export);
        }

        if let Some(profile) = self.state.fact_runtime.profile_configuration() {
            request = request.with_profile(profile);
        }

        if let Some(product) = &self.state.profile_product {
            // Product identities share immutable canonical strings across snapshots.
            request = request.with_profile_product(product.clone());
        }

        request
    }
}

/// Takes over what the tables of the updated snapshot are made from, and the tables that no edit changes.
fn reuse_syntax_and_tables(previous: &CompilationState, updated: &mut CompilationState) {
    let worker_budget = updated.options.worker_budget();
    let profile = updated.fact_runtime.profile_session();
    let inputs = updated.fact_runtime.input_snapshot();

    let (edits, edited) = edited_sources(previous, updated, &updated.fact_runtime)
        .into_iter()
        .unzip::<_, _, Vec<_>, Vec<_>>();

    updated.fact_runtime = previous.fact_runtime.updated(worker_budget, inputs, profile, &edits);

    // The snapshot before can still compute results. Copied only now, the values include all that the reused results hold.
    fork_semantic_values(previous, updated);

    // The runtime changes while the tables are made.
    let survivors = updated.fact_runtime.survivors().clone();

    reuse_indexed_cells(&previous.source_unit_syntax, &mut updated.source_unit_syntax, &survivors);
    reuse_indexed_cells(&previous.surface_syntax, &mut updated.surface_syntax, &survivors);
    replace_edited_syntax(updated, edited);
    reuse_indexed_cells(&previous.declaration_chunks, &mut updated.declaration_chunks, &survivors);

    updated.declaration_table_result = previous.declaration_table_result.updated(&survivors);
    updated.product_source_graph = previous.product_source_graph.updated(&survivors);
    updated.discovery_symbol_graph = previous.discovery_symbol_graph.updated(&survivors);
    updated.symbol_graph = previous.symbol_graph.updated(&survivors);

    let is_unedited =
        |source: SourceId| edits.iter().all(|edit| edit.source != source) && holds_source(&updated.sources, source);

    let keeps_unit = |anchor| keeps_unit(&edits, &updated.sources, anchor);

    updated.bound_unit_identities = previous.bound_unit_identities.updated(is_unedited, keeps_unit);

    // A reused constant can have code in it. A template that is built again records its own.
    let code = previous
        .constant_code_units
        .lock()
        .expect("no thread panics while it holds the source of the constant code")
        .iter()
        .filter(|(_, units)| units.values().all(|unit| keeps_unit(unit.source())))
        // The snapshots share the Arc-backed keys.
        .map(|(code, units)| (*code, units.clone()))
        .collect();

    updated.constant_code_units = std::sync::Mutex::new(code);
}

/// Returns whether a unit keeps its number. A unit in changed text does not, because the edit may have moved it.
fn keeps_unit(edits: &[SourceEdit], sources: &SourceStore, anchor: SyntaxAnchor) -> bool {
    let source = anchor.source_id();

    match edits.iter().find(|edit| edit.source == source) {
        Some(edit) => {
            let range = anchor.full_range();

            edit.changed.keeps(range.start().region(), range.end().region())
        }
        None => holds_source(sources, source),
    }
}

fn holds_source(sources: &SourceStore, source: SourceId) -> bool {
    source.is_generated() || sources.get(source).is_some()
}

fn fork_semantic_values(previous: &CompilationState, updated: &mut CompilationState) {
    let Some(Ok(previous_store)) = previous.semantic_values.get() else {
        return;
    };

    updated.semantic_values = std::sync::OnceLock::from(previous_store.fork());
}

/// Calls a macro with each cell that a snapshot takes over last, by its field and the key of its fact.
macro_rules! for_each_fixed_cell {
    ($each:ident) => {
        $each!(syntax_tree_result, CompilationFactKey::SyntaxTree);
        $each!(product_semantics, CompilationFactKey::ProductSemantics);
        $each!(imported_symbol_skeleton, CompilationFactKey::ImportedSymbolSkeleton);
        $each!(imported_diagnostics, CompilationFactKey::ImportedDiagnostics);
        $each!(implemented_traits, CompilationFactKey::ImplementedTraits);
        $each!(implementation_coherence, CompilationFactKey::ImplementationCoherence);
        $each!(callable_overload_validation, CompilationFactKey::CallableOverloadValidation);
        $each!(foreign_callable_validation, CompilationFactKey::ForeignCallableValidation);
        $each!(
            type_associated_implementation_index,
            CompilationFactKey::TypeAssociatedImplementationIndex
        );
        $each!(semantic_diagnostics, CompilationFactKey::SemanticDiagnostics);
        $each!(
            imported_standard_library_recognition,
            CompilationFactKey::ImportedStandardLibraryRecognition
        );
        $each!(
            execution_guarantee_diagnostics,
            CompilationFactKey::ExecutionGuaranteeDiagnostics
        );
        $each!(check_diagnostics, CompilationFactKey::CheckDiagnostics);
        $each!(
            package_interface_export_bundle,
            CompilationFactKey::PackageInterfaceExportBundle
        );
    };
}

/// Calls a macro with each list of cells by index that a snapshot takes over last.
macro_rules! for_each_indexed_cell {
    ($each:ident) => {
        $each!(declared_units, |index| CompilationFactKey::DeclaredUnits(SourceId::new(index)));
        $each!(source_bodies, |index| CompilationFactKey::SourceBodies(SourceId::new(index)));
        $each!(source_reference_indexes, |index| CompilationFactKey::SourceReferenceIndex(
            SourceId::new(index)
        ));
        $each!(loaded_dependency_interfaces, dependency_interface_key);
        $each!(loaded_dependency_implementations, dependency_implementation_key);
    };
}

/// Calls a macro with each map of cells that a snapshot takes over last, except the ones of the symbols.
macro_rules! for_each_mapped_cell {
    ($each:ident) => {
        $each!(callable_type_directives, |key| CompilationFactKey::CallableTypeDirectives(*key));
        $each!(test_discoveries, |key| CompilationFactKey::TestDiscovery(key.clone()));
        $each!(foreign_callable_contracts, |key| CompilationFactKey::ForeignCallableContract(
            *key
        ));
        $each!(foreign_static_contracts, |key| CompilationFactKey::ForeignStaticContract(*key));
        $each!(imported_semantics, |key| CompilationFactKey::ImportedSemanticRecord(*key));
        $each!(imported_constant_callable_bodies, |key| {
            CompilationFactKey::ImportedConstantCallableBody(*key)
        });
        $each!(imported_executable_templates, |key| {
            CompilationFactKey::ImportedExecutableTemplate(*key)
        });
        $each!(implementation_indexes, |key| CompilationFactKey::ImplementationIndex(*key));
        $each!(implementation_participation, |key| {
            CompilationFactKey::ImplementationParticipation(key.clone())
        });
        $each!(type_associated_surfaces, |key| CompilationFactKey::TypeAssociatedSurface(*key));
        $each!(declared_type_representations, |key| {
            CompilationFactKey::DeclaredTypeRepresentation(*key)
        });
        $each!(type_fields, |key| CompilationFactKey::TypeFields(key.0, key.1));
        $each!(contract_entry_templates, |key| CompilationFactKey::ContractEntryTemplate(
            key.0, key.1
        ));
        $each!(declared_type_requirements, |key| CompilationFactKey::DeclaredTypeRequirements(
            *key
        ));
        $each!(source_checks, |key| CompilationFactKey::SourceCheck(key.0, key.1));
        $each!(borrowed_inputs, |key| CompilationFactKey::BorrowedInputs(*key));
        $each!(implementation_candidate_sets, |key| {
            CompilationFactKey::ImplementationCandidateSet(*key)
        });
        $each!(trait_implementation_conformance, |key| {
            CompilationFactKey::TraitImplementationConformance(*key)
        });
        $each!(generic_constraint_satisfaction, |key| {
            CompilationFactKey::GenericConstraintSatisfaction(*key)
        });
        $each!(use_needs, |key| CompilationFactKey::UseNeeds(*key));
        $each!(part_traits, |key| CompilationFactKey::PartTraits(*key));
        $each!(parts_conditions, |key| CompilationFactKey::PartsConditions(key.0, key.1));
        $each!(parts_requirements, |key| CompilationFactKey::PartsRequirements(key.0, key.1));
        $each!(implementation_selections, |key| CompilationFactKey::ImplementationSelection(
            *key
        ));
        $each!(refinement_conformance, |key| CompilationFactKey::RefinementConformance(
            key.0, key.1
        ));
        $each!(iteration_sources, |key| CompilationFactKey::IterationSource(key.clone()));
        $each!(native_products, |key| CompilationFactKey::NativeProduct(Arc::new(key.clone())));
        $each!(constant_instances, |key| CompilationFactKey::ConstantInstance(Arc::new(
            key.clone()
        )));
        $each!(constant_calls, |key| CompilationFactKey::ConstantCall(Arc::new(key.clone())));
        $each!(codegen_artifacts, |key| CompilationFactKey::CodegenArtifact(Arc::new(
            key.clone()
        )));
        $each!(optimized_mir, |key| CompilationFactKey::OptimizedMir(Arc::new(key.clone())));
        $each!(bound_units, |key| CompilationFactKey::BoundUnit(key.clone()));
        $each!(declared_value_type_templates, |key| {
            CompilationFactKey::DeclaredValueTypeTemplates(key.clone())
        });
        $each!(expression_semantics, |key| CompilationFactKey::ExpressionSemantics(key.clone()));
        $each!(checked_patterns, |key| CompilationFactKey::CheckedPatterns(key.clone()));
        $each!(storage_plans, |key| CompilationFactKey::StoragePlan(key.clone()));
        $each!(storage_cleanup, |key| CompilationFactKey::StorageCleanup(key.clone()));
        $each!(memory_operations, |key| CompilationFactKey::MemoryOperations(key.clone()));
        $each!(visible_bodies, |key| CompilationFactKey::VisibleBody(key.clone()));
        $each!(generic_needs, |key| CompilationFactKey::GenericNeeds(key.clone()));
        $each!(constant_body_templates, |key| CompilationFactKey::ConstantBodyTemplate(
            key.clone()
        ));
        $each!(contract_clause_entries, |key| CompilationFactKey::ContractClauseEntries(
            key.clone()
        ));
        $each!(checked_body_behaviors, |key| CompilationFactKey::CheckedBodyBehavior(
            key.clone()
        ));
        $each!(unit_checks, |key| CompilationFactKey::UnitCheck(key.clone()));
        $each!(lowered_units, |key| CompilationFactKey::LoweredUnit(key.clone()));
        $each!(symbolic_constant_terms, |key| CompilationFactKey::SymbolicConstantTerm(
            key.clone()
        ));
        $each!(embedded_constant_values, |key| CompilationFactKey::EmbeddedConstantValue(
            key.clone()
        ));
    };
}

/// Takes over the survivors that are made from the tables.
fn reuse_results(previous: &CompilationState, updated: &mut CompilationState, survivors: &Survivors) {
    macro_rules! reuse {
        ($field:ident, $key:expr) => {
            updated.$field = previous.$field.updated(survivors);
        };
    }

    macro_rules! reuse_indexed {
        ($field:ident, $key:expr) => {
            reuse_indexed_cells(&previous.$field, &mut updated.$field, survivors);
        };
    }

    for_each_fixed_cell!(reuse);
    for_each_indexed_cell!(reuse_indexed);
    for_each_mapped_cell!(reuse);

    updated.symbol_semantics = previous.symbol_semantics.updated(survivors);
    updated.discovery_symbol_semantics = previous.discovery_symbol_semantics.updated(survivors);
}

fn reuse_indexed_cells<T>(previous: &[FactCell<T>], updated: &mut [FactCell<T>], survivors: &Survivors) {
    for (updated, previous) in updated.iter_mut().zip(previous) {
        *updated = previous.updated(survivors);
    }
}

#[cfg(test)]
fn dependency_interface_key(index: u32) -> CompilationFactKey {
    let Some(interface) = ImportedInterfaceId::try_from_index(index as usize) else {
        unreachable!("loaded dependency interface index must fit its compact identity");
    };

    CompilationFactKey::DependencyInterface(interface)
}

#[cfg(test)]
fn dependency_implementation_key(index: u32) -> CompilationFactKey {
    let Some(interface) = ImportedInterfaceId::try_from_index(index as usize) else {
        unreachable!("loaded dependency implementation index must fit its compact identity");
    };

    CompilationFactKey::DependencyImplementation(interface)
}

#[cfg(test)]
impl Compilation {
    /// Returns a snapshot of the same sources with the same numbers and semantic values, but without any other result.
    fn without_results(&self, sources: Vec<SourceInput>) -> Self {
        let mut snapshot = Self::load_inner(self.revised_request(sources), None, Some(&self.state.sources));

        reuse_syntax_and_tables(&self.state, snapshot.unique_state());

        snapshot
    }

    /// Returns the facts that both snapshots have computed with different results.
    fn different_results(&self, other: &Self) -> Vec<String> {
        let (left, right) = (&self.state, &other.state);

        let mut different = Vec::new();

        macro_rules! compare_fixed {
            ($field:ident, $key:expr) => {
                left.$field.compare(&right.$field, &$key, &mut different);
            };
        }

        macro_rules! compare_indexed {
            ($field:ident, $key:expr) => {
                for (index, (left, right)) in (0_u32..).zip(left.$field.iter().zip(&right.$field)) {
                    let key: fn(u32) -> CompilationFactKey = $key;

                    left.compare(right, &key(index), &mut different);
                }
            };
        }

        macro_rules! compare_mapped {
            ($field:ident, $key:expr) => {
                left.$field.compare(&right.$field, $key, &mut different);
            };
        }

        for_each_fixed_cell!(compare_fixed);
        for_each_indexed_cell!(compare_indexed);
        for_each_mapped_cell!(compare_mapped);

        left.symbol_semantics.compare(&right.symbol_semantics, &mut different);

        left.discovery_symbol_semantics
            .compare(&right.discovery_symbol_semantics, &mut different);

        different
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use bray_package_interface::PackageArtifactInput;
    use bray_runtime_interface::RuntimeAbiVersion;
    use bray_source::{SourceId, SourceIdentity, SourceInput, SourceVersion};
    use bray_symbols::{PackageIdentity, ProductKind, TypeData};
    use bray_syntax::SourceSyntaxNode;
    use bray_target::NativeTarget;
    use bray_testing::EditedProject;

    use super::Compilation;
    use crate::fact::{CancellationToken, QueryPriority};
    use crate::request::{CompilationOptions, CompilationRequest, DependencyInterfaceInput};
    use crate::test_support::{
        assert_boolean_constants, core_library_dependency, encoded_semantic_dependency, package_identity,
        source_callable_body_key, source_function_body_key,
    };
    use crate::{SelectedTarget, WorkerBudget};

    /// The source unit that edits replace, declaring one constant.
    const CHANGED_CONSTANT: &str = "module app.changed;\n\nconst value: i32 = 1;\n";

    /// The source unit that edits leave untouched, declaring one empty function.
    const STABLE_FUNCTION: &str = "module app.stable;\n\nfunc stable()\n{\n}\n";

    /// Three functions that each call the one before.
    const CALL_CHAIN: &str = r"module app;

func before(pos value: i32) -> i32
{
    return value;
}

func edited(pos value: i32) -> i32
{
    return before(value);
}

func after(pos value: i32) -> i32
{
    return edited(value);
}
";

    #[test]
    fn variable_width_source_edits_reuse_only_unaffected_source_results() {
        let previous = compilation([
            source(10, 0, CHANGED_CONSTANT),
            source(11, 0, STABLE_FUNCTION),
        ]);

        previous.source_unit_syntax(SourceId::new(0));
        previous.source_unit_syntax(SourceId::new(1));
        previous.declaration_chunk(SourceId::new(0));
        previous.declaration_chunk(SourceId::new(1));

        let stable_unit = source_callable_body_key(&previous);

        let _ = previous.bound_unit(stable_unit.clone());

        let updated = previous.updated(request(
            [
                source(10, 1, "module app.changed;\n\nconst value: i32 = 2_000_000;\n"),
                source(11, 0, STABLE_FUNCTION),
            ],
            options(ProductKind::Library, SelectedTarget::baseline()),
        ));

        assert!(!previous.state.source_unit_syntax[0].shares_storage_with(&updated.state.source_unit_syntax[0]));

        assert!(previous.state.source_unit_syntax[1].shares_storage_with(&updated.state.source_unit_syntax[1]));

        let previous_source = previous
            .source(SourceId::new(1))
            .unwrap_or_else(|| panic!("stable source must exist"))
            .shared_text();

        let updated_source = updated
            .source(SourceId::new(1))
            .unwrap_or_else(|| panic!("stable source must exist"))
            .shared_text();

        assert!(Arc::ptr_eq(&previous_source, &updated_source));

        assert!(previous.state.declaration_chunks[0].shares_storage_with(&updated.state.declaration_chunks[0]));

        assert!(previous.state.declaration_chunks[1].shares_storage_with(&updated.state.declaration_chunks[1]));

        assert!(
            previous
                .state
                .bound_units
                .shares_cell_with(&updated.state.bound_units, &stable_unit)
        );
    }

    #[test]
    fn body_edits_reuse_the_symbol_graph() {
        assert_symbol_graph_reuse("module app.changed;\n\n// note\nconst value: i32 = 2_000_000;\n", true);
    }

    #[test]
    fn declaration_edits_rebuild_the_symbol_graph() {
        assert_symbol_graph_reuse("module app.changed;\n\nconst renamed: i32 = 1;\n", false);
    }

    fn assert_symbol_graph_reuse(edited: &str, expected: bool) {
        let previous = compilation([
            source(10, 0, CHANGED_CONSTANT),
            source(11, 0, STABLE_FUNCTION),
        ]);

        previous
            .symbol_graph()
            .unwrap_or_else(|error| panic!("previous symbol graph must build: {error:?}"));

        let updated = previous.updated_sources(vec![source(10, 1, edited), source(11, 0, STABLE_FUNCTION)]);

        assert_eq!(
            previous.state.symbol_graph.shares_storage_with(&updated.state.symbol_graph),
            expected
        );
    }

    #[test]
    fn a_single_use_compilation_can_be_updated_but_lends_no_results() {
        let sources = || {
            [
                source(10, 0, CHANGED_CONSTANT),
                source(11, 0, STABLE_FUNCTION),
            ]
        };

        let options = options(ProductKind::Library, SelectedTarget::baseline());

        let previous = Compilation::load(request(sources(), options.clone().for_single_use()));

        assert!(previous.check_diagnostics().is_empty());

        let updated = previous.updated(request(sources(), options));

        assert!(updated.state.symbol_graph.get().is_none());
        assert!(updated.check_diagnostics().is_empty());
    }

    #[test]
    fn a_body_edit_keeps_the_results_of_other_bodies() {
        assert_eq!(
            kept_functions("return before(value);", "let first = value;\n    return before(first);"),
            ["before", "after"]
        );
    }

    #[test]
    fn a_comment_between_declarations_keeps_every_result() {
        assert_eq!(
            kept_functions("func edited", "// Ä note.\n\nfunc edited"),
            ["before", "edited", "after"]
        );
    }

    #[test]
    fn a_comment_in_a_body_keeps_the_results_of_other_bodies() {
        assert_eq!(
            kept_functions("return before(value);", "// Ä note.\n    return before(value);"),
            ["before", "after"]
        );
    }

    #[test]
    fn every_kept_result_is_the_one_that_the_new_text_gives() {
        for seed in 1..=4 {
            let mut project = EditedProject::new(seed);
            let mut snapshot = Compilation::load_sources(package_identity(), project.sources());
            let mut edits = Vec::new();

            snapshot.check_diagnostics();

            for _ in 0..40 {
                edits.push(project.edit());

                snapshot = snapshot.updated_sources(project.sources());
                snapshot.check_diagnostics();

                let recomputed = snapshot.without_results(project.sources());

                recomputed.check_diagnostics();

                let different = snapshot.different_results(&recomputed);

                assert!(different.is_empty(), "after {edits:#?}\n{}", different.join("\n"));
            }
        }
    }

    #[test]
    fn a_module_condition_follows_the_constant_that_it_reads() {
        let sources = |version, constant: &str| {
            vec![
                source(0, version, &format!("module app;\n\n{constant}\n")),
                source(1, 0, "@target(IS_OPEN)\nmodule app;\n\nfunc run() { missing(); }\n"),
            ]
        };

        let mut snapshot = Compilation::load_sources(package_identity(), sources(0, ""));

        for (version, constant) in (1..).zip([
            "const IS_OPEN: bool = true;",
            "const IS_OPEN: bool = false;",
            "",
        ]) {
            snapshot.check_diagnostics();
            snapshot = snapshot.updated_sources(sources(version, constant));

            let fresh = Compilation::load_sources(package_identity(), sources(version, constant));

            let kinds = |compilation: &Compilation| {
                compilation
                    .check_diagnostics()
                    .iter()
                    .map(|diagnostic| diagnostic.kind())
                    .collect::<Vec<_>>()
            };

            assert_eq!(kinds(&snapshot), kinds(&fresh), "{constant}");
        }
    }

    #[test]
    fn a_syntax_error_in_a_body_keeps_the_results_of_other_bodies() {
        assert_eq!(kept_functions("return before(value);", "return before(;"), ["before", "after"]);
    }

    #[test]
    fn a_changed_signature_keeps_the_names_in_other_bodies() {
        assert_eq!(
            kept_functions("func edited(pos value: i32)", "func edited(value: i32)"),
            ["before", "after"]
        );
    }

    #[test]
    fn a_body_edit_keeps_the_results_of_other_bodies_in_a_package_with_a_library() {
        let fixture = bray_package_interface::test_support::encoded_semantic_test_interface();

        // Like package discovery, each request selects the implementation of the library again.
        let library = || {
            [encoded_semantic_dependency(&fixture)
                .with_implementation_input(PackageArtifactInput::committed_file("library.brayimpl", [1; 32]))]
        };

        assert_eq!(
            kept_functions_with(library, "return before(value);", "return before(1);"),
            ["before", "after"]
        );
    }

    #[test]
    fn a_kept_surface_moves_to_the_edited_text() {
        let previous = compilation([source(10, 0, CHANGED_CONSTANT)]);

        previous.declaration_table();

        let edited = "module app.changed;\n\nconst value: i32 = 2_000_000;\n";
        let updated = previous.updated_sources(vec![source(10, 1, edited)]);

        let surface = updated.state.surface_syntax[0].get().expect("the update keeps the surface");

        assert_eq!(surface.source_units()[0].source().text(), edited);
    }

    #[test]
    fn an_update_continues_the_symbols_but_demands_no_other_results() {
        let previous = compilation([
            source(10, 0, CHANGED_CONSTANT),
            source(11, 0, STABLE_FUNCTION),
        ]);

        let _ = previous
            .symbol_graph()
            .unwrap_or_else(|error| panic!("previous symbol graph must build: {error:?}"));

        let updated = previous.updated(request(
            [
                source(10, 1, "module app.changed;\n\nconst value: i32 = 1;\nconst other: i32 = 2;\n"),
                source(11, 0, STABLE_FUNCTION),
            ],
            options(ProductKind::Library, SelectedTarget::baseline()),
        ));

        assert!(updated.state.symbol_graph.get().is_some());
        assert!(updated.state.declaration_table_result.get().is_none());
        assert!(updated.state.check_diagnostics.get().is_none());
    }

    #[test]
    fn updated_source_snapshots_preserve_the_configured_standard_library_root() {
        let directory = bray_testing::temporary_directory();

        let root = bray_standard_library::StandardLibraryRoot::try_new(directory.path())
            .unwrap_or_else(|| panic!("temporary root must be absolute"));

        let previous = Compilation::load(
            request(
                [source(10, 0, "module app;\n")],
                options(ProductKind::Library, SelectedTarget::baseline()),
            )
            .with_standard_library_root(root.clone()),
        );

        let updated = previous.updated_sources(vec![source(10, 1, "module app;\n")]);

        assert_eq!(
            updated.state.standard_library.as_ref().map(|resolver| resolver.root()),
            Some(&root)
        );

        assert_eq!(
            updated
                .state
                .dependency_interfaces
                .iter()
                .filter(|input| input.is_standard_library())
                .count(),
            0
        );

        assert_eq!(updated.source_diagnostics(), previous.source_diagnostics());
    }

    #[test]
    fn a_revision_of_a_toolchain_package_keeps_the_toolchain_packages_below_it() {
        let previous = Compilation::load(
            CompilationRequest::with_options(
                PackageIdentity::try_new("std").expect("the package identity is valid"),
                vec![source(10, 0, "module std;\n")],
                options(ProductKind::Library, SelectedTarget::baseline()),
            )
            .with_standard_library_source_authority()
            .with_dependency_interfaces([core_library_dependency(&SelectedTarget::baseline())]),
        );

        let updated = previous.updated_sources(vec![source(10, 1, "module std;\n")]);

        let dependencies = updated.state.dependency_interfaces.iter().map(|input| input.package().as_str());

        assert!(dependencies.eq(["core"]));
    }

    #[test]
    fn semantic_value_stores_are_snapshot_local() {
        let previous = compilation([source(10, 0, "module app;\n")]);

        let previous_store = previous
            .semantic_value_store()
            .unwrap_or_else(|error| panic!("previous semantic store must build: {error:?}"));

        let inherited = previous_store
            .intern_type(TypeData::Error)
            .unwrap_or_else(|error| panic!("previous semantic type must intern: {error:?}"));

        let updated = previous.updated(request(
            [source(10, 0, "module app;\n")],
            options(ProductKind::Library, SelectedTarget::baseline()),
        ));

        let updated_store = updated
            .semantic_value_store()
            .unwrap_or_else(|error| panic!("updated semantic store must build: {error:?}"));

        assert_ne!(previous_store.id(), updated_store.id());

        assert_eq!(updated_store.type_data(inherited), &TypeData::Error);
    }

    #[test]
    fn worker_budget_changes_reuse_semantics_with_forked_values() {
        let source_text = "module app;\n\nfunc stable()\n{\n}\n";
        let previous = compilation([source(10, 0, source_text)]);
        let stable_unit = source_callable_body_key(&previous);

        previous
            .storage_plan(stable_unit.clone())
            .unwrap_or_else(|error| panic!("previous storage plan must build: {error:?}"));

        let parallel =
            WorkerBudget::new(2).unwrap_or_else(|error| panic!("parallel worker budget must build: {error:?}"));

        let updated = previous.updated(request(
            [source(10, 0, source_text)],
            CompilationOptions::new(parallel, ProductKind::Library, SelectedTarget::baseline()),
        ));

        assert!(
            previous
                .state
                .bound_units
                .shares_cell_with(&updated.state.bound_units, &stable_unit)
        );

        assert!(
            previous
                .state
                .storage_plans
                .shares_cell_with(&updated.state.storage_plans, &stable_unit)
        );

        assert_ne!(
            previous
                .semantic_value_store()
                .unwrap_or_else(|error| panic!("previous semantic store must exist: {error:?}"))
                .id(),
            updated
                .semantic_value_store()
                .unwrap_or_else(|error| panic!("updated semantic store must exist: {error:?}"))
                .id()
        );
    }

    #[test]
    fn target_changes_invalidate_target_properties_without_invalidating_syntax() {
        let previous = compilation([source(10, 0, "module app;\n")]);

        previous.source_unit_syntax(SourceId::new(0));
        previous.selected_target();

        let baseline = SelectedTarget::baseline();

        let revised_target = SelectedTarget::new(baseline.profile().clone(), RuntimeAbiVersion::new(1, 1));

        let updated = previous.updated(request(
            [source(10, 0, "module app;\n")],
            options(ProductKind::Library, revised_target),
        ));

        assert!(previous.state.source_unit_syntax[0].shares_storage_with(&updated.state.source_unit_syntax[0]));

        assert_eq!(
            previous.selected_target().runtime_abi(),
            bray_runtime_interface::EXECUTION_ABI_VERSION
        );

        assert_eq!(updated.selected_target().runtime_abi(), RuntimeAbiVersion::new(1, 1));
    }

    #[test]
    fn target_changes_evaluate_the_constants_that_read_the_target_again() {
        const NAMED: &str = r#"module app;

const func system() -> string
{
    return target.identity.SYSTEM;
}

const LINUX: bool = system() == "linux";
"#;

        let request = |target| {
            request(
                [source(10, 0, NAMED)],
                options(ProductKind::Library, SelectedTarget::for_native(target)),
            )
        };

        let previous = Compilation::load(request(NativeTarget::X86_64LinuxGnu));

        assert_boolean_constants(&previous, &[("LINUX", true)]);

        let updated = previous.updated(request(NativeTarget::X86_64WindowsMsvc));

        assert_boolean_constants(&updated, &[("LINUX", false)]);
    }

    #[test]
    fn a_development_build_keeps_the_checks_that_need_what_a_loop_keeps() {
        // The condition of the loop proves the first addition. The second one needs that `index` never passes `limit`.
        const COUNTED: &str = r#"module app;

func counted(pos limit: u32) -> u32
    requires(limit < 100)
{
    let mut index: u32 = 0;

    while index < limit
    {
        index = index + 1;
    }

    return index + 1;
}
"#;

        let complete = || options(ProductKind::Library, SelectedTarget::baseline());

        let branches = |compilation: &Compilation| {
            let key = crate::test_support::source_callable_body_key(compilation);

            let lowered = compilation
                .lowered_unit(key)
                .unwrap_or_else(|error| panic!("the body must lower: {error:?}"));

            crate::test_support::lowered_mir(&lowered)
                .blocks()
                .iter()
                .filter(|block| matches!(block.terminator().kind(), bray_ir::MirTerminatorKind::Branch { .. }))
                .count()
        };

        let first = Compilation::load(request([source(10, 0, COUNTED)], complete()));

        // Only the condition of the loop.
        assert_eq!(branches(&first), 1);

        let development = first.updated(request([source(10, 0, COUNTED)], complete().for_development()));

        assert_eq!(branches(&development), 2);

        let second = development.updated(request([source(10, 0, COUNTED)], complete()));

        assert_eq!(branches(&second), 1);
    }

    #[test]
    fn product_changes_invalidate_product_semantics_without_invalidating_other_inputs() {
        let previous = compilation([source(10, 0, "module app;\n")]);

        previous.source_unit_syntax(SourceId::new(0));
        previous.selected_target();

        let _ = previous.product_source_graph();

        let updated = previous.updated(request(
            [source(10, 0, "module app;\n")],
            options(ProductKind::Executable, SelectedTarget::baseline()),
        ));

        assert!(previous.state.source_unit_syntax[0].shares_storage_with(&updated.state.source_unit_syntax[0]));

        assert_eq!(previous.selected_target(), updated.selected_target());

        assert!(
            !previous
                .state
                .product_source_graph
                .shares_storage_with(&updated.state.product_source_graph)
        );
    }

    #[test]
    fn an_update_during_a_check_holds_every_value_that_its_results_use() {
        // Each function has types of its own, so the check finds new values until it ends.
        let functions = (1..25)
            .map(|size| {
                format!(
                    "func read{size}(pos values: &[i32; {size}]) -> (i32, [u8; {size}]?)\n{{\n    return (values[0], none);\n}}\n"
                )
            })
            .collect::<String>();

        let checked = format!("module app.checked;\n\n{functions}");

        // An update parses the edited source while the check goes on, and a long one gives it more time to find values.
        let edited = |version: u64| {
            let constants = (0..1000)
                .map(|index| format!("const value{index}: i32 = {version};\n"))
                .collect::<String>();

            source(10, version, &format!("module app.changed;\n\n{constants}"))
        };

        let previous = compilation([edited(0), source(11, 0, &checked)]);

        let is_correct = |compilation: &Compilation| {
            compilation
                .semantic_diagnostics_for_source(
                    SourceId::new(1),
                    &CancellationToken::new(),
                    QueryPriority::Interactive,
                )
                .expect("the check of a source must complete")
                .is_empty()
        };

        previous.declaration_table_result();

        let updates = std::thread::scope(|scope| {
            let check = scope.spawn(|| assert!(is_correct(&previous)));
            let mut updates = Vec::new();

            for version in 1.. {
                updates.push(previous.updated_sources(vec![edited(version), source(11, 0, &checked)]));

                if check.is_finished() {
                    break;
                }
            }

            updates
        });

        for updated in updates {
            assert!(is_correct(&updated));
        }
    }

    #[test]
    fn repeated_updates_do_not_retain_obsolete_compilation_states() {
        let previous = compilation([source(10, 0, "module app;\n")]);

        previous.source_unit_syntax(SourceId::new(0));

        let updated = previous.updated(request(
            [source(10, 0, "module app;\n")],
            options(ProductKind::Library, SelectedTarget::baseline()),
        ));

        assert_eq!(updated.state.source_unit_syntax[0].storage_reference_count(), 2);

        drop(previous);

        assert_eq!(updated.state.source_unit_syntax[0].storage_reference_count(), 1);

        let newest = updated.updated(request(
            [source(10, 0, "module app;\n")],
            options(ProductKind::Library, SelectedTarget::baseline()),
        ));

        drop(updated);

        assert_eq!(newest.state.source_unit_syntax[0].storage_reference_count(), 1);
    }

    #[test]
    fn a_long_chain_of_edits_starts_over() {
        let mut snapshot = compilation([
            source(10, 0, CHANGED_CONSTANT),
            source(11, 0, STABLE_FUNCTION),
        ]);

        let starts_over = (1..=200).any(|version| {
            snapshot.check_diagnostics();

            let edited = format!("module app.changed;\n\nconst value_{version}: i32 = 1;\n");
            let updated = snapshot.updated_sources(vec![source(10, version, &edited), source(11, 0, STABLE_FUNCTION)]);

            let keeps_syntax =
                snapshot.state.source_unit_syntax[1].shares_storage_with(&updated.state.source_unit_syntax[1]);

            snapshot = updated;

            !keeps_syntax
        });

        assert!(starts_over);
    }

    /// Returns the functions whose bound bodies move to the next snapshot when an edit replaces `from` with `to`.
    fn kept_functions(from: &str, to: &str) -> Vec<&'static str> {
        kept_functions_with(|| None, from, to)
    }

    /// Does the same for a package whose requests each select its dependencies with `dependencies`.
    fn kept_functions_with<D>(dependencies: impl Fn() -> D, from: &str, to: &str) -> Vec<&'static str>
    where
        D: IntoIterator<Item = DependencyInterfaceInput>,
    {
        let request = |version, text: &str| {
            let options = options(ProductKind::Library, SelectedTarget::baseline());

            request([source(0, version, text)], options).with_dependency_interfaces(dependencies())
        };

        let names = ["before", "edited", "after"];
        let previous = Compilation::load(request(0, CALL_CHAIN));
        let keys = names.map(|name| source_function_body_key(&previous, name));

        for key in &keys {
            previous
                .bound_unit(key.clone())
                .unwrap_or_else(|error| panic!("the function must bind: {error:?}"));
        }

        let updated = previous.updated(request(1, &CALL_CHAIN.replacen(from, to, 1)));

        names
            .into_iter()
            .zip(&keys)
            .filter(|(_, key)| previous.state.bound_units.shares_cell_with(&updated.state.bound_units, key))
            .map(|(name, _)| name)
            .collect()
    }

    fn compilation<const N: usize>(sources: [SourceInput; N]) -> Compilation {
        Compilation::load(request(sources, options(ProductKind::Library, SelectedTarget::baseline())))
    }

    fn request(sources: impl IntoIterator<Item = SourceInput>, options: CompilationOptions) -> CompilationRequest {
        CompilationRequest::with_options(package_identity(), sources.into_iter().collect(), options)
    }

    fn options(product: ProductKind, target: SelectedTarget) -> CompilationOptions {
        CompilationOptions::new(WorkerBudget::serial(), product, target)
    }

    fn source(identity: u32, version: u64, text: &str) -> SourceInput {
        SourceInput::virtual_text(
            SourceIdentity::new(identity),
            format!("source-{identity}"),
            SourceVersion::new(version),
            text.to_owned(),
        )
    }
}
