use std::collections::BTreeMap;

use bray_diagnostics::DiagnosticBag;

use crate::chunk::{DiscoveredDeclaration, DiscoveredModulePart};
use crate::diagnostic::{DirectiveDiagnostics, declaration_diagnostics};
use crate::id::{ContainerId, DeclarationId, ModulePartId};
use crate::name::{DeclarationName, ModulePath};
use crate::record::{
    ContainerKind, ContainerRecord, ContainerRecordInput, DeclarationKind, DeclarationRecord, DeclarationRecordInput,
    ModulePartRecord, ModulePartRecordInput,
};
use crate::result::{DeclarationChunkResult, DeclarationTableResult};
use crate::table::DeclarationTable;

/// Merges borrowed source-unit declaration results into one deterministic table result.
///
/// A declaration that `previous` has too keeps its ID.
pub fn merge_declaration_chunks<'chunk>(
    chunks: impl IntoIterator<Item = &'chunk DeclarationChunkResult>,
    previous: Option<&DeclarationTable>,
) -> DeclarationTableResult {
    merge_declaration_chunks_with_selection(chunks, |_| true, |_| true, DirectiveDiagnostics::Indeterminate, previous)
}

/// Merges selected module contributions into one deterministic table result.
///
/// Diagnostics produced while discovering source units are retained even when
/// none of their module contributions are selected. A declaration that `previous` has too keeps its ID.
pub fn merge_selected_declaration_chunks<'chunk>(
    chunks: impl IntoIterator<Item = &'chunk DeclarationChunkResult>,
    include_module_part: impl FnMut(&DiscoveredModulePart) -> bool,
    include_declaration: impl FnMut(&DiscoveredDeclaration) -> bool,
    previous: Option<&DeclarationTable>,
) -> DeclarationTableResult {
    merge_declaration_chunks_with_selection(
        chunks,
        include_module_part,
        include_declaration,
        DirectiveDiagnostics::Selected,
        previous,
    )
}

fn merge_declaration_chunks_with_selection<'chunk>(
    chunks: impl IntoIterator<Item = &'chunk DeclarationChunkResult>,
    mut include_module_part: impl FnMut(&DiscoveredModulePart) -> bool,
    mut include_declaration: impl FnMut(&DiscoveredDeclaration) -> bool,
    directives: DirectiveDiagnostics,
    previous: Option<&DeclarationTable>,
) -> DeclarationTableResult {
    let mut builder = TableBuilder::new();
    let ordered_chunks = source_order_chunks(chunks);

    for part in ordered_chunks.iter().flat_map(|result| result.chunk().module_parts()) {
        if include_module_part(part) {
            builder.push_module_part(part, &mut include_declaration);
        }
    }

    let chunk_diagnostics = DiagnosticBag::merged_all(ordered_chunks.iter().map(|result| result.diagnostics()));

    let table = builder.finish(previous);

    let table_diagnostics = declaration_diagnostics(&table, directives);
    let diagnostics = chunk_diagnostics.merged(&table_diagnostics);

    DeclarationTableResult::new(table, diagnostics)
}

fn source_order_chunks<'chunk>(
    chunks: impl IntoIterator<Item = &'chunk DeclarationChunkResult>,
) -> Vec<&'chunk DeclarationChunkResult> {
    let mut indexed_chunks = chunks.into_iter().enumerate().collect::<Vec<_>>();

    indexed_chunks.sort_by_key(|(index, result)| (result.chunk().source_id(), *index));

    indexed_chunks.into_iter().map(|(_, chunk)| chunk).collect()
}

/// Collects the records of a table. Until [`Self::finish`] the IDs in them are positions in the lists.
struct TableBuilder {
    declarations: Vec<DeclarationRecordInput>,
    containers: Vec<ContainerBuilder>,
    module_parts: Vec<ModulePartRecordInput>,
    module_index: BTreeMap<ModulePath, ContainerId>,
}

impl TableBuilder {
    fn new() -> Self {
        let root_container = ContainerBuilder::new(None, ContainerKind::Root, None, None);

        Self {
            declarations: Vec::new(),
            containers: vec![root_container],
            module_parts: Vec::new(),
            module_index: BTreeMap::new(),
        }
    }

    fn push_module_part(
        &mut self,
        part: &DiscoveredModulePart,
        include_declaration: &mut impl FnMut(&DiscoveredDeclaration) -> bool,
    ) {
        let module_container = self.module_container_for(&part.path);

        // ModulePath clones share immutable segment storage across records and indexes.
        let module_name = Some(DeclarationName::Path(part.path.clone()));

        // Cached chunks and table records have independent immutable ownership.
        let module_declaration_surface = part.surface.clone();
        let module_part_surface = part.surface.clone();

        let module_declaration = self.push_declaration_record(DeclarationRecordInput {
            id: self.next_declaration_id(),
            kind: DeclarationKind::Module,
            owning_container: self.root_container_id(),
            name: module_name,
            syntax: part.syntax,
            surface: module_declaration_surface,
            child_container: Some(module_container),
        });

        self.container_mut(self.root_container_id())
            .declarations
            .push(module_declaration);

        let mut part_declarations = Vec::with_capacity(part.declarations.len());

        for declaration in &part.declarations {
            if !include_declaration(declaration) {
                continue;
            }

            let declaration_id = self.push_discovered_declaration(module_container, declaration, include_declaration);

            part_declarations.push(declaration_id);
        }

        let module_part_id = self.next_module_part_id();

        self.module_parts.push(ModulePartRecordInput {
            id: module_part_id,
            module_container,
            declaration: module_declaration,
            syntax: part.syntax,
            surface: module_part_surface,
            declarations: part_declarations.into_boxed_slice(),
        });

        self.container_mut(module_container).module_parts.push(module_part_id);
    }

    fn push_discovered_declaration(
        &mut self,
        owning_container: ContainerId,
        declaration: &DiscoveredDeclaration,
        include_declaration: &mut impl FnMut(&DiscoveredDeclaration) -> bool,
    ) -> DeclarationId {
        let child_container = self.child_container_for_declaration(declaration.kind, owning_container);

        // Cached chunks and table records have independent immutable ownership.
        let name = declaration.name.clone();
        let surface = declaration.surface.clone();

        let declaration_id = self.push_declaration_record(DeclarationRecordInput {
            id: self.next_declaration_id(),
            kind: declaration.kind,
            owning_container,
            name,
            syntax: declaration.syntax,
            surface,
            child_container,
        });

        self.container_mut(owning_container).declarations.push(declaration_id);

        if let Some(child_container) = child_container {
            for child in &declaration.children {
                if include_declaration(child) {
                    self.push_discovered_declaration(child_container, child, include_declaration);
                }
            }
        }

        declaration_id
    }

    fn push_declaration_record(&mut self, input: DeclarationRecordInput) -> DeclarationId {
        let id = input.id;

        self.declarations.push(input);

        id
    }

    fn module_container_for(&mut self, path: &ModulePath) -> ContainerId {
        if let Some(container_id) = self.module_index.get(path) {
            return *container_id;
        }

        let container_id = self.next_container_id();

        // ModulePath clones share immutable segment storage between the container and lookup key.
        let container_path = path.clone();

        self.module_index.insert(path.clone(), container_id);

        self.containers.push(ContainerBuilder::new(
            Some(self.next_declaration_id()),
            ContainerKind::Module,
            Some(self.root_container_id()),
            Some(container_path),
        ));

        container_id
    }

    fn child_container_for_declaration(&mut self, kind: DeclarationKind, parent: ContainerId) -> Option<ContainerId> {
        let container_kind = kind.child_container_kind()?;

        let container_id = self.next_container_id();

        self.containers.push(ContainerBuilder::new(
            Some(self.next_declaration_id()),
            container_kind,
            Some(parent),
            None,
        ));

        Some(container_id)
    }

    const fn root_container_id(&self) -> ContainerId {
        ContainerId::new(0)
    }

    fn next_declaration_id(&self) -> DeclarationId {
        DeclarationId::from_index(self.declarations.len())
    }

    fn next_container_id(&self) -> ContainerId {
        ContainerId::from_index(self.containers.len())
    }

    fn next_module_part_id(&self) -> ModulePartId {
        ModulePartId::from_index(self.module_parts.len())
    }

    fn container_mut(&mut self, id: ContainerId) -> &mut ContainerBuilder {
        let Some(index) = id.to_index() else {
            panic!("container ID must fit in usize");
        };

        match self.containers.get_mut(index) {
            Some(container) => container,
            None => panic!("container ID must refer to an existing container"),
        }
    }

    /// Gives the records the numbers of their declarations. A declaration that `previous` has too keeps its number.
    fn finish(self, previous: Option<&DeclarationTable>) -> DeclarationTable {
        let numbers = DeclarationTable::numbers(
            self.declarations
                .iter()
                .map(|declaration| (declaration.kind, declaration.syntax)),
            previous,
        );

        let declaration_id = |position: DeclarationId| {
            DeclarationId::new(numbers.number(position.to_index().expect("a position fits in usize")))
        };

        let container_ids = self
            .containers
            .iter()
            .map(|container| {
                container
                    .declaration
                    .map_or(ContainerId::ROOT, |id| ContainerId::of(declaration_id(id)))
            })
            .collect::<Vec<_>>();

        let container_id =
            |position: ContainerId| container_ids[position.to_index().expect("a position fits in usize")];

        let part_ids = self
            .module_parts
            .iter()
            .map(|part| ModulePartId::of(declaration_id(part.declaration)))
            .collect::<Vec<_>>();

        let declarations = self
            .declarations
            .into_iter()
            .map(|declaration| {
                DeclarationRecord::new(DeclarationRecordInput {
                    id: declaration_id(declaration.id),
                    owning_container: container_id(declaration.owning_container),
                    child_container: declaration.child_container.map(container_id),
                    ..declaration
                })
            })
            .collect();

        let containers = self
            .containers
            .into_iter()
            .zip(&container_ids)
            .map(|(container, id)| {
                ContainerRecord::new(ContainerRecordInput {
                    id: *id,
                    kind: container.kind,
                    parent: container.parent.map(container_id),
                    module_path: container.module_path,
                    declarations: container.declarations.into_iter().map(declaration_id).collect(),
                    module_parts: container
                        .module_parts
                        .into_iter()
                        .map(|part| part_ids[part.to_index().expect("a position fits in usize")])
                        .collect(),
                })
            })
            .collect();

        let module_parts = self
            .module_parts
            .into_iter()
            .map(|part| {
                ModulePartRecord::new(ModulePartRecordInput {
                    id: ModulePartId::of(declaration_id(part.declaration)),
                    module_container: container_id(part.module_container),
                    declaration: declaration_id(part.declaration),
                    declarations: part.declarations.into_iter().map(declaration_id).collect(),
                    ..part
                })
            })
            .collect();

        let module_index = self
            .module_index
            .into_iter()
            .map(|(path, container)| (path, container_id(container)))
            .collect();

        DeclarationTable::new(numbers, declarations, containers, module_parts, module_index)
    }
}

struct ContainerBuilder {
    /// The declaration that introduces the container, which comes right after it. The root has none.
    declaration: Option<DeclarationId>,
    kind: ContainerKind,
    parent: Option<ContainerId>,
    module_path: Option<ModulePath>,
    declarations: Vec<DeclarationId>,
    module_parts: Vec<ModulePartId>,
}

impl ContainerBuilder {
    fn new(
        declaration: Option<DeclarationId>,
        kind: ContainerKind,
        parent: Option<ContainerId>,
        module_path: Option<ModulePath>,
    ) -> Self {
        Self {
            declaration,
            kind,
            parent,
            module_path,
            declarations: Vec::new(),
            module_parts: Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::{ContainerRecord, DeclarationRecord, DeclarationTable, ModulePartRecord};
    use bray_diagnostics::DiagnosticKind;
    use bray_source::{TextRange, TextSize};
    use bray_syntax::SyntaxKind;
    use bray_testing::{test_source_at as source, test_source_store as source_store};

    use super::{merge_declaration_chunks, merge_selected_declaration_chunks};
    use crate::discover_source_unit_declarations;
    use crate::name::ModulePath;
    use crate::record::{ContainerKind, DeclarationKind};
    use crate::test_support::{parse_recovered_source_unit_for_test, parse_valid_source_unit_for_test};

    #[test]
    fn merge_combines_multiple_source_units_that_contribute_to_one_module() {
        let sources = source_store([
            "module core.io;\nfunc read() {}\n",
            "module core.io {\nconst Size: Int = 1;\n}\n",
        ]);

        let first = discover_source_unit_declarations(&parse_valid_source_unit_for_test(source(&sources, 0)));

        let second = discover_source_unit_declarations(&parse_valid_source_unit_for_test(source(&sources, 1)));

        let forward = merge_table_for_test([&first, &second]);
        let reverse = merge_table_for_test([&second, &first]);

        assert_eq!(forward, reverse);

        let module_path = ModulePath::new(["core", "io"]);

        let module = match forward.module_container(&module_path) {
            Some(module) => module,
            None => panic!("expected core.io module container"),
        };

        assert_eq!(forward.module_containers().count(), 1);
        assert_eq!(module.module_parts().len(), 2);

        let declaration_kinds = module
            .declarations()
            .iter()
            .map(|id| declaration_kind(&forward, *id))
            .collect::<Vec<_>>();

        assert_eq!(declaration_kinds, [DeclarationKind::Function, DeclarationKind::Constant]);

        let part_source_ids = module
            .module_parts()
            .iter()
            .map(|id| module_part_source_id(&forward, *id))
            .collect::<Vec<_>>();

        assert_eq!(
            part_source_ids,
            [
                source(&sources, 0).source_id(),
                source(&sources, 1).source_id()
            ]
        );
    }

    #[test]
    fn selected_merge_retains_only_enabled_module_contributions() {
        let sources = source_store([
            "module app.enabled;\nfunc present() {}\n",
            "module app.disabled;\nfunc absent() {}\n",
        ]);

        let enabled = discover_source_unit_declarations(&parse_valid_source_unit_for_test(source(&sources, 0)));

        let disabled = discover_source_unit_declarations(&parse_valid_source_unit_for_test(source(&sources, 1)));

        let result = merge_selected_declaration_chunks(
            [&disabled, &enabled],
            |part| part.path().dotted() == "app.enabled",
            |_| true,
            None,
        );

        assert!(result.diagnostics().is_empty());

        let names = result
            .table()
            .declarations()
            .iter()
            .filter_map(|declaration| declaration.name())
            .filter_map(crate::DeclarationName::as_identifier)
            .collect::<Vec<_>>();

        assert_eq!(names, ["present"]);

        assert!(result.table().module_container(&ModulePath::new(["app", "disabled"])).is_none());
    }

    #[test]
    fn selected_merge_validates_enabled_directive_bearing_declarations() {
        let sources = source_store([concat!(
            "module app;\n",
            "@test\n",
            "func duplicate() {}\n",
            "@test\n",
            "func duplicate() {}\n",
        )]);

        let chunk = discover_source_unit_declarations(&parse_valid_source_unit_for_test(source(&sources, 0)));

        let result = merge_selected_declaration_chunks([&chunk], |_| true, |_| true, None);

        assert_eq!(
            result
                .diagnostics()
                .iter()
                .map(|diagnostic| diagnostic.kind())
                .collect::<Vec<_>>(),
            [DiagnosticKind::DeclarationDuplicateName]
        );
    }

    #[test]
    fn merge_combines_multiple_block_module_parts_for_one_module() {
        let sources = source_store([concat!(
            "module core { struct Point { x: Int; } }\n",
            "module core { impl Point { func translate() {} } }",
        )]);

        let chunk = discover_source_unit_declarations(&parse_valid_source_unit_for_test(source(&sources, 0)));

        let table = merge_table_for_test([&chunk]);

        let module = match table.module_container(&ModulePath::new(["core"])) {
            Some(module) => module,
            None => panic!("expected core module container"),
        };

        assert_eq!(
            module.module_parts(),
            table.module_parts().iter().map(ModulePartRecord::id).collect::<Vec<_>>()
        );

        assert_eq!(
            module
                .module_parts()
                .iter()
                .map(|id| table.module_part(*id).map(|part| part.syntax_kind()))
                .collect::<Vec<_>>(),
            [
                Some(SyntaxKind::BlockModuleDeclaration),
                Some(SyntaxKind::BlockModuleDeclaration)
            ]
        );

        assert_eq!(
            module
                .declarations()
                .iter()
                .map(|id| declaration_kind(&table, *id))
                .collect::<Vec<_>>(),
            [
                DeclarationKind::Struct,
                DeclarationKind::InherentImplementation
            ]
        );
    }

    #[test]
    fn merge_is_deterministic_for_reversed_chunks_with_nested_child_containers() {
        let sources = source_store([
            "module core; struct Point { x: Int; }\n",
            "module core; union Maybe { Some(value: Int); }\n",
        ]);

        let first = discover_source_unit_declarations(&parse_valid_source_unit_for_test(source(&sources, 0)));

        let second = discover_source_unit_declarations(&parse_valid_source_unit_for_test(source(&sources, 1)));

        let forward = merge_table_for_test([&first, &second]);
        let reverse = merge_table_for_test([&second, &first]);

        assert_eq!(forward, reverse);

        let module = match forward.module_container(&ModulePath::new(["core"])) {
            Some(module) => module,
            None => panic!("expected core module container"),
        };

        let [struct_id, union_id] = module.declarations() else {
            panic!("expected struct and union declarations: {:?}", module.declarations());
        };

        assert_eq!(child_container_kind(&forward, *struct_id), Some(ContainerKind::Type));

        assert_eq!(child_declaration_kinds(&forward, *struct_id), [DeclarationKind::StructField]);

        assert_eq!(child_container_kind(&forward, *union_id), Some(ContainerKind::Type));

        let [variant_id] = child_declaration_ids(&forward, *union_id) else {
            panic!("expected one union variant");
        };

        assert_eq!(child_container_kind(&forward, *variant_id), Some(ContainerKind::Variant));

        assert_eq!(
            child_declaration_kinds(&forward, *variant_id),
            [DeclarationKind::UnionPayloadField]
        );
    }

    #[test]
    fn merge_assigns_stable_ids_for_mixed_source_unit_and_block_module_parts() {
        let sources = source_store([
            "module core; struct Point { x: Int; }\n",
            "module core { union Maybe { Some(value: Int); } }\n",
        ]);

        let source_unit_part =
            discover_source_unit_declarations(&parse_valid_source_unit_for_test(source(&sources, 0)));

        let block_part = discover_source_unit_declarations(&parse_valid_source_unit_for_test(source(&sources, 1)));

        let forward = merge_table_for_test([&source_unit_part, &block_part]);
        let reverse = merge_table_for_test([&block_part, &source_unit_part]);

        assert_eq!(forward, reverse);

        // Every ID follows from the place of a declaration in the source. The root has the number zero.
        let place = |raw: u32| match raw {
            0 => 0,
            raw => {
                1 + forward
                    .declarations()
                    .iter()
                    .position(|declaration| declaration.id().raw() == raw)
                    .expect("every ID has the number of a declaration")
            }
        };

        assert_eq!(
            forward
                .declarations()
                .iter()
                .map(|declaration| {
                    (
                        place(declaration.id().raw()),
                        declaration.kind(),
                        place(declaration.owning_container().raw()),
                    )
                })
                .collect::<Vec<_>>(),
            [
                (1, DeclarationKind::Module, 0),
                (2, DeclarationKind::Struct, 1),
                (3, DeclarationKind::StructField, 2),
                (4, DeclarationKind::Module, 0),
                (5, DeclarationKind::Union, 1),
                (6, DeclarationKind::UnionVariant, 5),
                (7, DeclarationKind::UnionPayloadField, 6),
            ]
        );

        assert_eq!(
            forward
                .containers()
                .iter()
                .map(|container| {
                    (
                        place(container.id().raw()),
                        container.kind(),
                        container.parent().map(|parent| place(parent.raw())),
                    )
                })
                .collect::<Vec<_>>(),
            [
                (0, ContainerKind::Root, None),
                (1, ContainerKind::Module, Some(0)),
                (2, ContainerKind::Type, Some(1)),
                (5, ContainerKind::Type, Some(1)),
                (6, ContainerKind::Variant, Some(5)),
            ]
        );

        assert_eq!(
            forward
                .module_parts()
                .iter()
                .map(|part| { (place(part.id().raw()), part.syntax_kind(), place(part.module_container().raw()),) })
                .collect::<Vec<_>>(),
            [
                (1, SyntaxKind::SourceUnitModuleDeclaration, 1),
                (4, SyntaxKind::BlockModuleDeclaration, 1),
            ]
        );
    }

    #[test]
    fn declarations_keep_their_ids_when_others_change() {
        let before = "module core; struct Point { x: Int; } func first() {} func last() {}";
        let after = "module core; const NEW: Int = 1; struct Point { x: Int; y: Int; } func last() {} func added() {}";

        let previous_sources = source_store([before]);
        let previous_source = source(&previous_sources, 0);
        let previous_chunk = discover_source_unit_declarations(&parse_valid_source_unit_for_test(previous_source));
        let previous = merge_table_for_test([&previous_chunk]);

        let sources = source_store([after]);
        let source = source(&sources, 0);

        source.continue_regions(previous_source);

        let chunk = discover_source_unit_declarations(&parse_valid_source_unit_for_test(source));
        let table = merge_declaration_chunks([&chunk], Some(&previous)).into_parts().0;

        let ids = |table: &DeclarationTable, name: &str| {
            table
                .declarations()
                .iter()
                .filter(|declaration| {
                    declaration.name().is_some_and(|found| {
                        found.as_identifier() == Some(name) || found.as_path().is_some_and(|path| path.dotted() == name)
                    })
                })
                .map(DeclarationRecord::id)
                .collect::<Vec<_>>()
        };

        for name in ["core", "Point", "x", "last"] {
            assert_eq!(ids(&table, name), ids(&previous, name), "{name}");
        }

        assert_eq!(table.containers()[1].id(), previous.containers()[1].id());
        assert!(table.declarations().is_sorted_by_key(DeclarationRecord::id));
        assert!(table.containers().is_sorted_by_key(ContainerRecord::id));

        for name in ["NEW", "y", "added"] {
            let [id] = ids(&table, name)[..] else {
                panic!("the source declares {name} once");
            };

            assert!(table.declaration(id).is_some());
        }
    }

    #[test]
    fn merge_preserves_recovered_declaration_names_ranges_and_container_placement() {
        let source_text = "module main; struct Point\nusing core;";
        let sources = source_store([source_text]);
        let snapshot = source(&sources, 0);

        let chunk = discover_source_unit_declarations(&parse_recovered_source_unit_for_test(snapshot));

        let table = merge_table_for_test([&chunk]);

        let module = match table.module_container(&ModulePath::new(["main"])) {
            Some(module) => module,
            None => panic!("expected main module container"),
        };

        let [struct_id, using_id] = module.declarations() else {
            panic!(
                "expected recovered struct and following using declaration: {:?}",
                module.declarations()
            );
        };

        let struct_declaration = match table.declaration(*struct_id) {
            Some(declaration) => declaration,
            None => panic!("struct declaration ID should exist"),
        };

        let using_declaration = match table.declaration(*using_id) {
            Some(declaration) => declaration,
            None => panic!("using declaration ID should exist"),
        };

        assert_eq!(
            struct_declaration.name().and_then(crate::DeclarationName::as_identifier),
            Some("Point")
        );

        assert_eq!(
            struct_declaration.syntax_anchor().full_text_range(snapshot),
            TextRange::new(TextSize::new(13), TextSize::new(26))
        );

        assert!(struct_declaration.is_recovered());
        assert_eq!(struct_declaration.owning_container(), module.id());

        assert_eq!(child_container_kind(&table, *struct_id), Some(ContainerKind::Type));

        assert_eq!(using_declaration.kind(), DeclarationKind::Using);

        assert_eq!(
            using_declaration.syntax_anchor().full_text_range(snapshot),
            TextRange::new(TextSize::new(26), TextSize::new(37))
        );

        assert!(!using_declaration.is_recovered());
        assert_eq!(using_declaration.owning_container(), module.id());
    }

    #[test]
    fn merge_populates_child_containers_for_container_owning_declarations() {
        let sources = source_store([concat!(
            "module core;\n",
            "struct Resource { value: Int; construct() -> Self {} func make() {} }\n",
            "union Maybe { Some(value: Int); None; }\n",
            "trait Scope { type Item; const Size: Int; enter() -> Guard; func show(); }\n",
            "impl Resource { type Item = Element; const Size: Int = 1; construct() -> Self {} exit() {} func make() {} }",
        )]);

        let chunk = discover_source_unit_declarations(&parse_valid_source_unit_for_test(source(&sources, 0)));

        let table = merge_table_for_test([&chunk]);

        let module = match table.module_container(&ModulePath::new(["core"])) {
            Some(module) => module,
            None => panic!("expected core module container"),
        };

        assert_eq!(
            module
                .declarations()
                .iter()
                .filter_map(|id| child_container_kind(&table, *id))
                .collect::<Vec<_>>(),
            [
                ContainerKind::Type,
                ContainerKind::Type,
                ContainerKind::Trait,
                ContainerKind::Implementation
            ]
        );

        let [struct_id, union_id, trait_id, implementation_id] = module.declarations() else {
            panic!("expected four module declarations: {:?}", module.declarations());
        };

        assert_eq!(
            child_declaration_kinds(&table, *struct_id),
            [
                DeclarationKind::StructField,
                DeclarationKind::TypeConstructorMember,
                DeclarationKind::TypeCallableMember,
            ]
        );

        assert_eq!(
            child_declaration_kinds(&table, *union_id),
            [DeclarationKind::UnionVariant, DeclarationKind::UnionVariant]
        );

        assert_eq!(
            child_declaration_kinds(&table, *trait_id),
            [
                DeclarationKind::TraitTypeMember,
                DeclarationKind::TraitConstantMember,
                DeclarationKind::TraitScopeEnterRequirement,
                DeclarationKind::TraitCallableMember,
            ]
        );

        assert_eq!(
            child_declaration_kinds(&table, *implementation_id),
            [
                DeclarationKind::ImplementationTypeMemberBinding,
                DeclarationKind::Constant,
                DeclarationKind::TypeConstructorMember,
                DeclarationKind::ScopeExitMember,
                DeclarationKind::TypeCallableMember,
            ]
        );

        assert_eq!(child_identifier_names(&table, *struct_id), ["value", "make"]);

        assert_eq!(
            child_keyword_names(&table, *implementation_id),
            [SyntaxKind::ConstructKeyword, SyntaxKind::ExitKeyword]
        );
    }

    #[test]
    fn merge_preserves_member_containers_from_multiple_module_parts() {
        let sources = source_store([
            "module core;\nstruct Point { x: Int; }\n",
            "module core;\nimpl Point { func translate() {} }\n",
        ]);

        let first = discover_source_unit_declarations(&parse_valid_source_unit_for_test(source(&sources, 0)));

        let second = discover_source_unit_declarations(&parse_valid_source_unit_for_test(source(&sources, 1)));

        let table = merge_table_for_test([&first, &second]);

        let module = match table.module_container(&ModulePath::new(["core"])) {
            Some(module) => module,
            None => panic!("expected core module container"),
        };

        let [struct_id, implementation_id] = module.declarations() else {
            panic!("expected two module declarations: {:?}", module.declarations());
        };

        assert_eq!(module.module_parts().len(), 2);

        assert_eq!(child_declaration_kinds(&table, *struct_id), [DeclarationKind::StructField]);

        assert_eq!(
            child_declaration_kinds(&table, *implementation_id),
            [DeclarationKind::TypeCallableMember]
        );
    }

    #[test]
    fn merge_populates_child_containers_for_signatures_and_variants() {
        let sources = source_store([concat!(
            "trusted module core;\n",
            "func main<T, const N: Int>(value: T) {}\n",
            "trusted predicate valid<T, const N: Int>(value: T);\n",
            "union Maybe { Some(value: Int, fallback: Int); }",
        )]);

        let chunk = discover_source_unit_declarations(&parse_valid_source_unit_for_test(source(&sources, 0)));

        let table = merge_table_for_test([&chunk]);

        let module = match table.module_container(&ModulePath::new(["core"])) {
            Some(module) => module,
            None => panic!("expected core module container"),
        };

        let [function_id, predicate_id, union_id] = module.declarations() else {
            panic!("expected three module declarations: {:?}", module.declarations());
        };

        assert_eq!(child_container_kind(&table, *function_id), Some(ContainerKind::Signature));

        assert_eq!(child_container_kind(&table, *predicate_id), Some(ContainerKind::Signature));

        assert_eq!(
            child_declaration_kinds(&table, *function_id),
            [
                DeclarationKind::GenericTypeParameter,
                DeclarationKind::GenericConstParameter,
                DeclarationKind::CallableParameter,
            ]
        );

        assert_eq!(child_identifier_names(&table, *function_id), ["T", "N", "value"]);

        assert_eq!(
            child_declaration_kinds(&table, *predicate_id),
            [
                DeclarationKind::GenericTypeParameter,
                DeclarationKind::GenericConstParameter,
                DeclarationKind::PredicateParameter,
            ]
        );

        assert_eq!(child_identifier_names(&table, *predicate_id), ["T", "N", "value"]);

        let [variant_id] = child_declaration_ids(&table, *union_id) else {
            panic!("expected one union variant");
        };

        assert_eq!(child_container_kind(&table, *variant_id), Some(ContainerKind::Variant));

        assert_eq!(
            child_declaration_kinds(&table, *variant_id),
            [
                DeclarationKind::UnionPayloadField,
                DeclarationKind::UnionPayloadField
            ]
        );

        assert_eq!(child_identifier_names(&table, *variant_id), ["value", "fallback"]);
    }

    #[test]
    fn merge_preserves_syntax_anchors_and_surface_metadata() {
        let sources = source_store([concat!(
            "@test internal module core;\n",
            "@parts(Copyable) public struct Resource { public mut value: Int; }\n",
        )]);

        let snapshot = source(&sources, 0);
        let chunk = discover_source_unit_declarations(&parse_valid_source_unit_for_test(snapshot));
        let table = merge_table_for_test([&chunk]);

        let module = match table.module_container(&ModulePath::new(["core"])) {
            Some(module) => module,
            None => panic!("expected core module container"),
        };

        let [module_part_id] = module.module_parts() else {
            panic!("expected one module part: {:?}", module.module_parts());
        };

        let module_part = match table.module_part(*module_part_id) {
            Some(part) => part,
            None => panic!("module part ID should exist: {module_part_id:?}"),
        };

        let module_declaration = match table.declaration(module_part.declaration()) {
            Some(declaration) => declaration,
            None => panic!("module declaration ID should exist"),
        };

        assert_eq!(module_part.syntax_anchor().source_id(), snapshot.source_id());

        assert_eq!(
            module_part.syntax_anchor().syntax_kind(),
            SyntaxKind::SourceUnitModuleDeclaration
        );

        assert_eq!(module_declaration.syntax_anchor(), module_part.syntax_anchor());

        assert_eq!(module_declaration.surface(), module_part.surface());

        assert_eq!(module_part.surface().visibility(), Some(SyntaxKind::InternalKeyword));

        assert_eq!(anchor_kinds(module_part.surface().directives()), [SyntaxKind::TestDirective]);

        let [struct_id] = module.declarations() else {
            panic!("expected one module declaration: {:?}", module.declarations());
        };

        let struct_declaration = match table.declaration(*struct_id) {
            Some(declaration) => declaration,
            None => panic!("struct declaration ID should exist"),
        };

        assert_eq!(struct_declaration.syntax_kind(), SyntaxKind::StructDeclaration);

        assert_eq!(struct_declaration.surface().visibility(), Some(SyntaxKind::PublicKeyword));

        assert_eq!(
            anchor_kinds(struct_declaration.surface().directives()),
            [SyntaxKind::PartsDirective]
        );

        let [field_id] = child_declaration_ids(&table, *struct_id) else {
            panic!("expected one struct field");
        };

        let field = match table.declaration(*field_id) {
            Some(declaration) => declaration,
            None => panic!("field declaration ID should exist"),
        };

        assert_eq!(field.surface().visibility(), Some(SyntaxKind::PublicKeyword));

        assert_eq!(field.surface().modifiers(), &[SyntaxKind::MutKeyword]);
    }

    fn declaration_kind(table: &crate::DeclarationTable, id: crate::DeclarationId) -> DeclarationKind {
        match table.declaration(id) {
            Some(declaration) => declaration.kind(),
            None => panic!("declaration ID should exist: {id:?}"),
        }
    }

    fn module_part_source_id(table: &crate::DeclarationTable, id: crate::ModulePartId) -> bray_source::SourceId {
        match table.module_part(id) {
            Some(part) => part.source_id(),
            None => panic!("module part ID should exist: {id:?}"),
        }
    }

    fn child_container_kind(
        table: &crate::DeclarationTable,
        declaration_id: crate::DeclarationId,
    ) -> Option<ContainerKind> {
        let declaration = match table.declaration(declaration_id) {
            Some(declaration) => declaration,
            None => panic!("declaration ID should exist: {declaration_id:?}"),
        };

        let child_container = declaration.child_container()?;

        match table.container(child_container) {
            Some(container) => Some(container.kind()),
            None => panic!("child container ID should exist: {child_container:?}"),
        }
    }

    fn child_declaration_kinds(
        table: &crate::DeclarationTable,
        declaration_id: crate::DeclarationId,
    ) -> Vec<DeclarationKind> {
        child_declaration_ids(table, declaration_id)
            .iter()
            .map(|id| declaration_kind(table, *id))
            .collect()
    }

    fn child_identifier_names(table: &crate::DeclarationTable, declaration_id: crate::DeclarationId) -> Vec<&str> {
        child_declaration_ids(table, declaration_id)
            .iter()
            .filter_map(|id| declaration_identifier_name(table, *id))
            .collect()
    }

    fn child_keyword_names(table: &crate::DeclarationTable, declaration_id: crate::DeclarationId) -> Vec<SyntaxKind> {
        child_declaration_ids(table, declaration_id)
            .iter()
            .filter_map(|id| declaration_keyword_name(table, *id))
            .collect()
    }

    fn child_declaration_ids(
        table: &crate::DeclarationTable,
        declaration_id: crate::DeclarationId,
    ) -> &[crate::DeclarationId] {
        let declaration = match table.declaration(declaration_id) {
            Some(declaration) => declaration,
            None => panic!("declaration ID should exist: {declaration_id:?}"),
        };

        let child_container = match declaration.child_container() {
            Some(child_container) => child_container,
            None => panic!("declaration should have a child container: {declaration_id:?}"),
        };

        match table.container(child_container) {
            Some(container) => container.declarations(),
            None => panic!("child container ID should exist: {child_container:?}"),
        }
    }

    fn declaration_identifier_name(
        table: &crate::DeclarationTable,
        declaration_id: crate::DeclarationId,
    ) -> Option<&str> {
        let declaration = match table.declaration(declaration_id) {
            Some(declaration) => declaration,
            None => panic!("declaration ID should exist: {declaration_id:?}"),
        };

        declaration.name().and_then(crate::DeclarationName::as_identifier)
    }

    fn declaration_keyword_name(
        table: &crate::DeclarationTable,
        declaration_id: crate::DeclarationId,
    ) -> Option<SyntaxKind> {
        let declaration = match table.declaration(declaration_id) {
            Some(declaration) => declaration,
            None => panic!("declaration ID should exist: {declaration_id:?}"),
        };

        declaration.name().and_then(crate::DeclarationName::as_keyword)
    }

    fn anchor_kinds(anchors: &[crate::SyntaxAnchor]) -> Vec<SyntaxKind> {
        anchors.iter().map(|anchor| anchor.syntax_kind()).collect()
    }

    fn merge_table_for_test<'chunk>(
        chunks: impl IntoIterator<Item = &'chunk crate::DeclarationChunkResult>,
    ) -> crate::DeclarationTable {
        let result = merge_declaration_chunks(chunks, None);

        assert!(result.diagnostics().is_empty());

        let (table, _diagnostics) = result.into_parts();

        table
    }
}
