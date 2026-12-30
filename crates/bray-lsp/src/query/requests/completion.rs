use super::QueryError;
use super::presentation::{declaration_label, source, symbol_completion_kind};
use crate::model::{CompletionItem, CompletionItemData, DeclarationReference, MarkupContent, Position};
use crate::workspace::{DocumentSnapshot, offset_for_position};
use bray_compilation::{CancellationToken, CompletionCandidate, CompletionPosition, QueryPriority};
use bray_declarations::DeclarationTable;
use bray_source::{SourceIdentity, TextSize};
use bray_symbols::{AnyLocalSymbolId, SymbolGraph, SymbolKind};
use std::collections::BTreeMap;

use bray_tooling::format_semantic_type;

pub(super) fn completion(
    document: &DocumentSnapshot,
    position: Position,
    cancellation: &CancellationToken,
) -> Result<Vec<CompletionItem>, QueryError> {
    let source = source(document)?;
    let compilation = document.compilation.as_ref();
    let offset = compilation.completion_offset(document.source_id, offset_for_position(source, position)?);
    let mut items = Items::new(document)?;

    // After the `.` of a member access, only the receiver's members apply.
    if let Some(members) = compilation.member_completion_candidates_at(
        document.source_id,
        offset,
        cancellation,
        QueryPriority::Interactive,
    )? {
        for member in &members {
            items.candidate(member, SortGroup::Specific);
        }

        return Ok(items.finish());
    }

    let position =
        compilation.completion_position_at(document.source_id, offset, cancellation, QueryPriority::Interactive)?;

    for keyword in position.keywords() {
        items.keyword(keyword);
    }

    if matches!(position, CompletionPosition::Keywords(_)) {
        return Ok(items.finish());
    }

    if let CompletionPosition::Pattern(candidates) | CompletionPosition::Argument(candidates) = &position {
        for candidate in candidates {
            items.candidate(candidate, SortGroup::Specific);
        }
    }

    for candidate in
        compilation.completion_candidates_at(document.source_id, offset, cancellation, QueryPriority::Interactive)?
    {
        if position.accepts(candidate.kind()) {
            items.candidate(&candidate, SortGroup::Scope);
        }
    }

    // Local names are values, which a type or a pattern cannot name.
    if !position.accepts(SymbolKind::LocalBinding) {
        return Ok(items.finish());
    }

    let locals = compilation.local_completion_candidates_at(
        document.source_id,
        offset,
        cancellation,
        QueryPriority::Interactive,
    )?;

    let binding_types = compilation
        .local_binding_types_at(document.source_id, offset, cancellation, QueryPriority::Interactive)?
        .into_iter()
        .collect::<BTreeMap<_, _>>();

    let values = compilation.semantic_value_store()?;
    let symbols = compilation.symbol_graph()?;

    for (local, symbol) in locals {
        let ty = match symbol {
            AnyLocalSymbolId::Binding(binding) => binding_types.get(&binding),
            _ => None,
        };

        items.local(&local, ty.and_then(|ty| format_semantic_type(values, symbols, *ty)));
    }

    Ok(items.finish())
}

/// Adds the documentation comments of the declaration a completion item names.
pub(super) fn resolve_completion(document: &DocumentSnapshot, mut item: CompletionItem) -> CompletionItem {
    let compilation = document.compilation.as_ref();

    // A declaration in a source that changed since the completion no longer starts at the recorded offset.
    item.documentation = item
        .data
        .declaration
        .and_then(|declaration| {
            let source = compilation
                .sources()
                .latest_for_identity(SourceIdentity::new(declaration.source))
                .filter(|source| source.version().raw() == declaration.version)?;

            compilation.declaration_documentation(source.source_id(), TextSize::new(declaration.offset))
        })
        .map(|value| MarkupContent { kind: "markdown", value });

    item
}

/// Completion items in the order an editor shows them: the group first, then the scope distance, then the label.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum SortGroup {
    /// What the position asks for in particular: a receiver's members, a pattern's variants or argument names.
    Specific,
    /// Local names, innermost scope first.
    Local,
    /// Members of the enclosing declarations, innermost first, and then modules.
    Scope,
    Keyword,
}

struct Entry {
    kind: u32,
    detail: Option<String>,
    group: SortGroup,
    distance: usize,
    declaration: Option<DeclarationReference>,
}

/// Completion items by label. The first item added for a label wins.
struct Items<'a> {
    document: &'a DocumentSnapshot,
    graph: &'a SymbolGraph,
    declarations: &'a DeclarationTable,
    entries: BTreeMap<String, Entry>,
}

impl<'a> Items<'a> {
    fn new(document: &'a DocumentSnapshot) -> Result<Self, QueryError> {
        Ok(Self {
            document,
            graph: document.compilation.symbol_graph()?,
            declarations: document.compilation.product_source_graph()?.declarations(),
            entries: BTreeMap::new(),
        })
    }

    fn candidate(&mut self, candidate: &CompletionCandidate, group: SortGroup) {
        let Self { document, graph, declarations, entries } = self;

        entries.entry(candidate.name().to_owned()).or_insert_with(|| {
            let declaration = candidate.symbol().and_then(|symbol| {
                let record = declarations.declaration(graph.symbol_declaration(symbol)?)?;

                Some((document.compilation.source(record.source_id())?, record))
            });

            Entry {
                kind: symbol_completion_kind(candidate.kind()),
                detail: Some(declaration.map_or_else(
                    || candidate.kind().as_str().to_owned(),
                    |(source, record)| signature(&declaration_label(source, record)),
                )),
                group,
                distance: candidate.distance(),
                declaration: declaration.map(|(source, record)| DeclarationReference {
                    source: source.identity().raw(),
                    version: source.version().raw(),
                    offset: record.span().resolve(source).start().into(),
                }),
            }
        });
    }

    fn local(&mut self, local: &CompletionCandidate, ty: Option<String>) {
        self.entries.entry(local.name().to_owned()).or_insert_with(|| Entry {
            kind: symbol_completion_kind(local.kind()),
            detail: Some(ty.unwrap_or_else(|| local.kind().as_str().to_owned())),
            group: SortGroup::Local,
            distance: local.distance(),
            declaration: None,
        });
    }

    fn keyword(&mut self, keyword: &str) {
        self.entries.entry(keyword.to_owned()).or_insert(Entry {
            kind: KEYWORD_COMPLETION_KIND,
            detail: Some("keyword".to_owned()),
            group: SortGroup::Keyword,
            distance: 0,
            declaration: None,
        });
    }

    fn finish(self) -> Vec<CompletionItem> {
        self.entries
            .into_iter()
            .map(|(label, entry)| CompletionItem {
                sort_text: format!("{}{:04}{label}", entry.group as u8, entry.distance),
                label,
                kind: entry.kind,
                detail: entry.detail,
                documentation: None,
                data: CompletionItemData {
                    uri: self.document.uri.clone(),
                    declaration: entry.declaration,
                },
            })
            .collect()
    }
}

/// Puts a declaration's text on one line.
fn signature(label: &str) -> String {
    label.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The LSP completion item kind of a keyword.
const KEYWORD_COMPLETION_KIND: u32 = 14;
