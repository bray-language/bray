//! Checks that every answer of the tables that an edit changes comes from a piece that counts as changed.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::sync::Arc;

use bray_declarations::{
    ChangedPieces, DeclarationTable, PieceReader, TablePiece, discover_source_unit_declarations,
    merge_declaration_chunks,
};
use bray_source::SourceStore;
use bray_symbols::{AnySymbolId, CompilerKnownSymbolProvider, ModuleOwnerId, PackageIdentity, SymbolGraph};
use bray_syntax::SyntaxTree;
use bray_testing::EditedProject;

thread_local! {
    static READS: RefCell<Vec<TablePiece>> = const { RefCell::new(Vec::new()) };
}

struct Version {
    sources: SourceStore,
    declarations: DeclarationTable,
    symbols: SymbolGraph,
}

impl Version {
    fn new(project: &EditedProject, provider: &Arc<CompilerKnownSymbolProvider>, previous: Option<&Self>) -> Self {
        let mut sources = SourceStore::new();

        for source in project.sources() {
            let source = sources.insert_input(source).expect("the source must load");

            if let Some(previous) = previous.and_then(|previous| previous.sources.get(source)) {
                sources
                    .get(source)
                    .expect("the source is in the store")
                    .continue_regions(previous);
            }
        }

        let parsed = sources.iter().map(bray_parser::parse_source_unit).collect::<Vec<_>>();

        let chunks = parsed
            .iter()
            .map(|result| discover_source_unit_declarations(result.source_unit()))
            .collect::<Vec<_>>();

        let merged = merge_declaration_chunks(chunks.iter(), previous.map(|previous| &previous.declarations));
        let syntax = SyntaxTree::compilation_unit(parsed.iter().map(|result| result.source_unit().clone()));

        let symbols = SymbolGraph::build_source_with_provider(
            PackageIdentity::try_new("test.package").expect("the identity is valid"),
            merged.table(),
            |_| &syntax,
            Arc::clone(provider),
            previous.map(|previous| &previous.symbols),
        )
        .expect("the symbol graph must build");

        let reader = PieceReader::new(|piece| READS.with_borrow_mut(|reads| reads.push(piece)));

        Self {
            sources,
            declarations: merged.into_parts().0.observed(reader),
            symbols: symbols.observed(reader),
        }
    }

    fn symbol_ids(&self) -> BTreeSet<AnySymbolId> {
        let mut found = BTreeSet::new();

        let mut next = self
            .symbols
            .packages()
            .iter()
            .map(|package| package.id().into())
            .collect::<Vec<_>>();

        next.extend(self.symbols.modules().iter().map(|module| AnySymbolId::from(module.id())));

        while let Some(symbol) = next.pop() {
            if found.insert(symbol) {
                next.extend(self.symbols.declaration_children(symbol));
            }
        }

        found
    }
}

/// Compares the answers of both versions to one question.
fn assert_announced(
    previous: &Version,
    current: &Version,
    changed: &ChangedPieces,
    question: &str,
    answer: impl Fn(&Version) -> String,
) {
    READS.with_borrow_mut(Vec::clear);

    let before = answer(previous);
    let is_announced = READS.with_borrow(|reads| reads.iter().any(|piece| changed.contains(*piece)));
    let after = answer(current);

    assert!(before == after || is_announced, "{question}:\n  {before}\n  {after}");
}

fn assert_differences_are_announced(previous: &Version, current: &Version) {
    let mut changed = ChangedPieces::default();

    current.declarations.compare(&previous.declarations, &mut changed);
    current.symbols.compare(&previous.symbols, &mut changed);

    let assert_answer = |question: &str, answer: &dyn Fn(&Version) -> String| {
        assert_announced(previous, current, &changed, question, answer);
    };

    assert_answer("declarations", &|version| format!("{:?}", version.declarations.declarations()));
    assert_answer("containers", &|version| format!("{:?}", version.declarations.containers()));
    assert_answer("module parts", &|version| format!("{:?}", version.declarations.module_parts()));

    for source in previous
        .sources
        .iter()
        .chain(current.sources.iter())
        .map(|source| source.source_id())
    {
        assert_answer("declarations of a source", &|version| {
            format!("{:?}", version.declarations.source_declarations(source))
        });
    }

    let tables = [&previous.declarations, &current.declarations];

    for declaration in tables.iter().flat_map(|table| table.declarations()).map(|record| record.id()) {
        assert_answer("declaration", &|version| {
            format!("{:?}", version.declarations.declaration(declaration))
        });

        assert_answer("symbol of a declaration", &|version| {
            format!("{:?}", version.symbols.symbol_for_declaration(declaration))
        });
    }

    for container in tables.iter().flat_map(|table| table.containers()) {
        assert_answer("container", &|version| {
            format!("{:?}", version.declarations.container(container.id()))
        });

        if let Some(path) = container.module_path() {
            assert_answer("container of a path", &|version| {
                format!("{:?}", version.declarations.module_container_id(path))
            });
        }
    }

    for part in tables.iter().flat_map(|table| table.module_parts()) {
        assert_answer("module part", &|version| {
            format!("{:?}", version.declarations.module_part(part.id()))
        });

        assert_answer("links", &|version| {
            format!("{:?}", version.declarations.link_declarations(part.id()))
        });

        assert_answer("module of a part", &|version| {
            format!("{:?}", version.symbols.module_for_part(part.id()).map(|module| module.id()))
        });
    }

    let graphs = [&previous.symbols, &current.symbols];

    for module in graphs.iter().flat_map(|graph| graph.modules()) {
        assert_answer("module", &|version| format!("{:?}", version.symbols.module(module.id())));

        assert_answer("module of a path", &|version| {
            let owner: ModuleOwnerId = module.owner();

            format!(
                "{:?}",
                version.symbols.module_by_path(owner, module.path()).map(|module| module.id())
            )
        });
    }

    assert_answer("modules", &|version| format!("{:?}", version.symbols.modules()));
    assert_answer("functions", &|version| format!("{:?}", version.symbols.functions()));
    assert_answer("structs", &|version| format!("{:?}", version.symbols.structures()));
    assert_answer("receivers", &|version| format!("{:?}", version.symbols.receiver_parameters()));

    let symbols = previous
        .symbol_ids()
        .into_iter()
        .chain(current.symbol_ids())
        .collect::<BTreeSet<_>>();

    let names = symbols
        .iter()
        .flat_map(|symbol| graphs.map(|graph| graph.member_name(*symbol).map(|name| name.as_str().to_owned())))
        .flatten()
        .collect::<BTreeSet<_>>();

    for symbol in symbols {
        assert_answer("children", &|version| {
            format!("{:?}", version.symbols.declaration_children(symbol))
        });

        assert_answer("members", &|version| format!("{:?}", version.symbols.members(symbol)));
        assert_answer("name", &|version| format!("{:?}", version.symbols.member_name(symbol)));
        assert_answer("entry", &|version| format!("{:?}", version.symbols.member_entry(symbol)));
        assert_answer("key", &|version| format!("{:?}", version.symbols.symbol_key(symbol)));

        assert_answer("anchor", &|version| {
            format!("{:?}", version.symbols.declaration_syntax_anchor(symbol))
        });

        assert_answer("owner", &|version| format!("{:?}", version.symbols.containing_symbol(symbol)));

        assert_answer("recovery", &|version| {
            format!("{:?}", version.symbols.symbol_is_recovered(symbol))
        });

        for name in &names {
            assert_answer(name, &|version| format!("{:?}", version.symbols.lookup_member(symbol, name)));
        }
    }
}

#[test]
fn every_changed_answer_comes_from_a_changed_piece() {
    let provider = Arc::new(CompilerKnownSymbolProvider::build());

    for seed in 1..=8 {
        let mut project = EditedProject::new(seed);
        let mut version = Version::new(&project, &provider, None);

        for _ in 0..20 {
            let edit = project.edit();
            let next = Version::new(&project, &provider, Some(&version));

            println!("{edit}");
            assert_differences_are_announced(&version, &next);

            version = next;
        }
    }
}
