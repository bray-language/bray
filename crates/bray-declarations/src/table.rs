use std::collections::BTreeMap;
use std::hash::{Hash, Hasher};

use bray_base::SpacedNumbers;
use bray_source::{SourceId, StablePosition};

use crate::id::{ContainerId, DeclarationId, ModulePartId};
use crate::name::ModulePath;
use crate::piece::{ChangedPieces, PieceReader, TablePiece, TablePieceKind};
use crate::record::{ContainerKind, ContainerRecord, DeclarationKind, DeclarationRecord, ModulePartRecord};
use crate::surface::SyntaxAnchor;

/// Immutable declaration discovery table for one compilation input set.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DeclarationTable {
    /// The raw IDs of the declarations.
    numbers: SpacedNumbers,
    declarations: Box<[DeclarationRecord]>,
    containers: Box<[ContainerRecord]>,
    module_parts: Box<[ModulePartRecord]>,
    module_index: BTreeMap<ModulePath, ContainerId>,
    link_index: Box<[Box<[DeclarationId]>]>,
    reader: PieceReader,
}

impl Hash for DeclarationTable {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.declarations.hash(state);
        self.containers.hash(state);
        self.module_parts.hash(state);
        self.module_index.hash(state);
    }
}

impl DeclarationTable {
    pub(crate) fn new(
        numbers: SpacedNumbers,
        declarations: Box<[DeclarationRecord]>,
        containers: Box<[ContainerRecord]>,
        module_parts: Box<[ModulePartRecord]>,
        module_index: BTreeMap<ModulePath, ContainerId>,
    ) -> Self {
        let link_index = module_parts
            .iter()
            .map(|part| {
                part.declarations()
                    .iter()
                    .copied()
                    .filter(|id| {
                        numbers
                            .position(id.raw())
                            .is_none_or(|position| declarations[position].kind().is_link())
                    })
                    .collect()
            })
            .collect();

        Self {
            numbers,
            declarations,
            containers,
            module_parts,
            module_index,
            link_index,
            reader: PieceReader::default(),
        }
    }

    /// Returns the table with every access to one of its pieces announced to `reader`.
    #[must_use]
    pub fn observed(mut self, reader: PieceReader) -> Self {
        self.reader = reader;

        for container in &mut self.containers {
            container.observe(reader);
        }

        for part in &mut self.module_parts {
            part.observe(reader);
        }

        self
    }

    /// Adds the pieces that differ from `previous`, the table that this one continues, to `changes`.
    pub fn compare(&self, previous: &Self, changes: &mut ChangedPieces) {
        let source_of = |declaration: &DeclarationRecord| declaration.syntax_anchor().source_id().raw();

        changes.compare(
            &previous.declarations,
            &self.declarations,
            DeclarationRecord::id,
            |left, right| left == right,
            |changes, declaration| {
                changes.insert(TablePiece::new(TablePieceKind::Declaration, declaration.id().raw()));
                changes.insert(TablePiece::new(TablePieceKind::SourceDeclarations, source_of(declaration)));
                changes.insert(TablePiece::new(TablePieceKind::Declarations, 0));
            },
        );

        changes.compare(
            &previous.containers,
            &self.containers,
            ContainerRecord::id,
            |left, right| left == right,
            |changes, container| {
                let id = container.id();

                let has_same_head = previous
                    .find_container(id)
                    .zip(self.find_container(id))
                    .is_some_and(|(left, right)| left.has_same_head(right));

                if !has_same_head {
                    changes.insert(TablePiece::new(TablePieceKind::Container, id.raw()));

                    if let Some(path) = container.module_path() {
                        changes.insert(TablePiece::of_key(TablePieceKind::ModuleContainer, path));
                    }
                }

                changes.insert(TablePiece::new(TablePieceKind::ContainerMembers, id.raw()));
                changes.insert(TablePiece::new(TablePieceKind::Containers, 0));
            },
        );

        changes.compare(
            &previous.module_parts,
            &self.module_parts,
            ModulePartRecord::id,
            |left, right| left == right,
            |changes, part| {
                let id = part.id();

                let has_same_head = previous
                    .find_module_part(id)
                    .zip(self.find_module_part(id))
                    .is_some_and(|(left, right)| left.has_same_head(right));

                if !has_same_head {
                    changes.insert(TablePiece::new(TablePieceKind::ModulePart, id.raw()));
                }

                if previous.find_links(id) != self.find_links(id) {
                    changes.insert(TablePiece::new(TablePieceKind::ModulePartLinks, id.raw()));
                }

                changes.insert(TablePiece::new(TablePieceKind::ModulePartMembers, id.raw()));
                changes.insert(TablePiece::new(TablePieceKind::ModuleParts, 0));
            },
        );
    }

    /// Numbers declarations in source order. A declaration that `previous` has too keeps its number.
    ///
    /// A place names one declaration in every version of a source, so it finds the declaration again.
    pub(crate) fn numbers(
        declarations: impl ExactSizeIterator<Item = (DeclarationKind, SyntaxAnchor)>,
        previous: Option<&Self>,
    ) -> SpacedNumbers {
        let count = declarations.len();

        // A table that has more declarations than that is still complete. Its symbol graph reports the error.
        let bits = if count < 1 << DeclarationId::BITS {
            DeclarationId::BITS
        } else {
            u32::BITS - 1
        };

        let key = |kind: DeclarationKind, syntax: SyntaxAnchor| (kind, syntax.source_id(), syntax.full_range().start());

        let Some(previous) = previous else {
            return SpacedNumbers::new(count, bits);
        };

        SpacedNumbers::continued::<(DeclarationKind, SourceId, StablePosition)>(
            previous
                .declarations
                .iter()
                .map(|declaration| key(declaration.kind(), declaration.syntax_anchor()))
                .zip(previous.numbers.iter()),
            declarations.map(|(kind, syntax)| key(kind, syntax)),
            bits,
        )
    }

    /// Returns the raw values of the declaration IDs.
    pub const fn declaration_numbers(&self) -> &SpacedNumbers {
        &self.numbers
    }

    /// Returns the root declaration container.
    pub const fn root_container(&self) -> ContainerId {
        ContainerId::ROOT
    }

    /// Returns all declaration records in stable ID order.
    pub fn declarations(&self) -> &[DeclarationRecord] {
        self.reader.read(|| TablePiece::new(TablePieceKind::Declarations, 0));

        &self.declarations
    }

    /// Returns the declaration records of one source unit in stable ID order.
    pub fn source_declarations(&self, source: SourceId) -> &[DeclarationRecord] {
        self.reader
            .read(|| TablePiece::new(TablePieceKind::SourceDeclarations, source.raw()));

        // The merge adds one source unit after the other in source ID order.
        let start = self
            .declarations
            .partition_point(|declaration| declaration.syntax_anchor().source_id() < source);

        let following = &self.declarations[start..];
        let count = following.partition_point(|declaration| declaration.syntax_anchor().source_id() == source);

        &following[..count]
    }

    /// Returns all container records in stable ID order.
    pub fn containers(&self) -> &[ContainerRecord] {
        self.reader.read(|| TablePiece::new(TablePieceKind::Containers, 0));

        &self.containers
    }

    /// Returns all module-part records in stable ID order.
    pub fn module_parts(&self) -> &[ModulePartRecord] {
        self.reader.read(|| TablePiece::new(TablePieceKind::ModuleParts, 0));

        &self.module_parts
    }

    /// Returns a declaration record by ID.
    pub fn declaration(&self, id: DeclarationId) -> Option<&DeclarationRecord> {
        self.reader.read(|| TablePiece::new(TablePieceKind::Declaration, id.raw()));

        self.declarations.get(self.numbers.position(id.raw())?)
    }

    /// Returns a container record by ID.
    pub fn container(&self, id: ContainerId) -> Option<&ContainerRecord> {
        self.reader.read(|| TablePiece::new(TablePieceKind::Container, id.raw()));

        self.find_container(id)
    }

    fn find_container(&self, id: ContainerId) -> Option<&ContainerRecord> {
        // The declarations that introduce the containers have the same order.
        let position = self.containers.binary_search_by_key(&id, ContainerRecord::id).ok()?;

        self.containers.get(position)
    }

    /// Returns a module-part record by ID.
    pub fn module_part(&self, id: ModulePartId) -> Option<&ModulePartRecord> {
        self.reader.read(|| TablePiece::new(TablePieceKind::ModulePart, id.raw()));

        self.find_module_part(id)
    }

    fn find_module_part(&self, id: ModulePartId) -> Option<&ModulePartRecord> {
        self.module_parts.get(self.module_part_position(id)?)
    }

    /// Returns the `using` and `export` declarations of one module part in source order.
    ///
    /// Unresolved declaration references remain visible for caller validation.
    pub fn link_declarations(&self, part: ModulePartId) -> Option<&[DeclarationId]> {
        self.reader
            .read(|| TablePiece::new(TablePieceKind::ModulePartLinks, part.raw()));

        self.find_links(part)
    }

    fn find_links(&self, part: ModulePartId) -> Option<&[DeclarationId]> {
        self.link_index.get(self.module_part_position(part)?).map(AsRef::as_ref)
    }

    fn module_part_position(&self, id: ModulePartId) -> Option<usize> {
        self.module_parts.binary_search_by_key(&id, ModulePartRecord::id).ok()
    }

    /// Returns module containers in stable container ID order.
    pub fn module_containers(&self) -> impl Iterator<Item = &ContainerRecord> {
        self.containers()
            .iter()
            .filter(|container| container.kind() == ContainerKind::Module)
    }

    /// Returns the module container ID for a syntactic module path.
    pub fn module_container_id(&self, path: &ModulePath) -> Option<ContainerId> {
        self.reader.read(|| TablePiece::of_key(TablePieceKind::ModuleContainer, path));

        self.module_index.get(path).copied()
    }

    /// Returns the module container for a syntactic module path.
    pub fn module_container(&self, path: &ModulePath) -> Option<&ContainerRecord> {
        self.container(self.module_container_id(path)?)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};

    use bray_source::SourceId;

    use super::DeclarationTable;
    use crate::record::{DeclarationKind, ModulePartRecord, ModulePartRecordInput};
    use crate::{DeclarationId, ModulePartId};

    fn discovered_table(inputs: &[&str]) -> DeclarationTable {
        let sources = bray_testing::test_source_store(inputs.iter().copied());

        let chunks = (0..inputs.len())
            .map(|index| {
                let source = bray_testing::test_source_at(
                    &sources,
                    u32::try_from(index).expect("fixture value must fit the requested representation"),
                );

                let syntax = crate::test_support::parse_valid_source_unit_for_test(source);

                crate::discover_source_unit_declarations(&syntax)
            })
            .collect::<Vec<_>>();

        crate::merge_declaration_chunks(chunks.iter(), None).into_parts().0
    }

    #[test]
    fn source_declarations_are_those_of_one_source_unit() {
        let table = discovered_table(&[
            "module app; func first() {}",
            "module app;",
            "module app; func second() {} func third() {}",
            "module app; func fourth() {}",
        ]);

        for source in (0..5).map(SourceId::new) {
            let expected = table
                .declarations()
                .iter()
                .filter(|declaration| declaration.syntax_anchor().source_id() == source)
                .collect::<Vec<_>>();

            assert_eq!(table.source_declarations(source).iter().collect::<Vec<_>>(), expected);
        }
    }

    #[test]
    fn using_lookup_keeps_each_module_part_in_source_order() {
        let table = discovered_table(&[
            r#"
            module app;

            func first()
            {
            }

            using library.one;

            func second()
            {
            }

            using library.two;
            "#,
            r#"
            module app
            {
                func third()
                {
                }

                using library.three;
            }

            module empty
            {
                func fourth()
                {
                }
            }
            "#,
        ]);

        for part in table.module_parts() {
            let expected = part
                .declarations()
                .iter()
                .copied()
                .filter(|id| {
                    table
                        .declaration(*id)
                        .expect("fixture `declaration` call must succeed")
                        .kind()
                        .is_link()
                })
                .collect::<Vec<_>>();

            assert_eq!(table.link_declarations(part.id()), Some(expected.as_slice()));
        }

        assert_eq!(table.link_declarations(ModulePartId::new(u32::MAX)), None);

        assert_eq!(table.link_declarations(table.module_parts()[2].id()), Some([].as_slice()));
    }

    #[test]
    fn using_lookup_excludes_unselected_module_contributions() {
        let sources = bray_testing::test_source_store([
            r#"
            module app.enabled;

            using library.one;

            func present()
            {
            }
            "#,
            r#"
            module app.disabled;

            using library.two;

            func absent()
            {
            }
            "#,
        ]);

        let chunks = (0..2)
            .map(|index| {
                let source = bray_testing::test_source_at(&sources, index);
                let syntax = crate::test_support::parse_valid_source_unit_for_test(source);

                crate::discover_source_unit_declarations(&syntax)
            })
            .collect::<Vec<_>>();

        let result = crate::merge_selected_declaration_chunks(
            chunks.iter(),
            |part| part.path().dotted() == "app.enabled",
            |_| true,
            None,
        );

        let table = result.table();

        assert_eq!(table.module_parts().len(), 1);

        let imports = table
            .link_declarations(table.module_parts()[0].id())
            .expect("fixture `link_declarations` call must succeed");

        assert_eq!(imports.len(), 1);

        assert_eq!(
            table
                .declaration(imports[0])
                .expect("fixture `declaration` call must succeed")
                .kind(),
            DeclarationKind::Using
        );

        assert!(table.module_container(&crate::ModulePath::new(["app", "disabled"])).is_none());
    }

    #[test]
    fn using_lookup_preserves_unresolved_references_between_imports() {
        let table = discovered_table(&[r#"
        module app;

        using library.one;

        func ordinary()
        {
        }

        using library.two;
        "#]);

        let part = &table.module_parts()[0];

        let imports = table
            .link_declarations(part.id())
            .expect("fixture `link_declarations` call must succeed");

        let unresolved = DeclarationId::new(u32::MAX);
        let candidates = vec![imports[0], unresolved, imports[1]];
        let declarations = vec![imports[0], part.declarations()[1], unresolved, imports[1]];

        let malformed = ModulePartRecord::new(ModulePartRecordInput {
            id: part.id(),
            module_container: part.module_container(),
            declaration: part.declaration(),
            syntax: part.syntax_anchor(),
            surface: part.surface().clone(),
            declarations: declarations.into_boxed_slice(),
        });

        let table = DeclarationTable::new(
            table.numbers,
            table.declarations,
            table.containers,
            vec![malformed].into_boxed_slice(),
            table.module_index,
        );

        assert_eq!(
            table.link_declarations(table.module_parts()[0].id()),
            Some(candidates.as_slice())
        );
    }

    #[test]
    fn link_index_preserves_the_logical_table_hash() {
        let table = discovered_table(&[r#"
        module app;

        using library.one;

        func ordinary()
        {
        }
        "#]);

        let mut original = DefaultHasher::new();

        table.declarations.hash(&mut original);
        table.containers.hash(&mut original);
        table.module_parts.hash(&mut original);
        table.module_index.hash(&mut original);

        let mut indexed = DefaultHasher::new();

        table.hash(&mut indexed);

        assert_eq!(indexed.finish(), original.finish());
    }

    #[test]
    fn declaration_tables_are_send_and_sync() {
        fn assert_send_sync<T: Send + Sync>() {}

        assert_send_sync::<DeclarationTable>();
    }
}
