use super::QueryError;
use super::presentation::{
    declaration_label, declaration_name, declaration_symbol_kind, editor_range, location_for_anchor, source,
};
use crate::model::Position;
use crate::model::{DocumentSymbol, Hover, Location, MarkupContent};
use crate::workspace::{DocumentSnapshot, offset_for_position};
use bray_bound_tree::BoundReferenceTarget;
use bray_compilation::{CancellationToken, QueryPriority, SemanticAvailability};
use bray_declarations::ContainerId;
use bray_source::{SourceId, SourceSnapshot};
use bray_tooling::format_semantic_type;

pub(super) fn hover(
    document: &DocumentSnapshot,
    position: Position,
    cancellation: &CancellationToken,
) -> Result<Option<Hover>, QueryError> {
    let source = source(document)?;
    let offset = offset_for_position(source, position)?;
    let compilation = document.compilation.as_ref();
    let mut sections = Vec::new();
    let mut range = None;

    // A name shows what it names. Any other syntax shows the declaration around it.
    let named = match compilation.symbol_at(document.source_id, offset, cancellation, QueryPriority::Interactive)? {
        SemanticAvailability::Available(symbol) => Some(symbol),
        SemanticAvailability::Recovered(symbol) => symbol,
        SemanticAvailability::Unavailable => None,
    };

    let declaration = match named {
        Some(BoundReferenceTarget::Surface(symbol)) => {
            range = compilation
                .syntax_at(document.source_id, offset, cancellation, QueryPriority::Interactive)?
                .and_then(|syntax| editor_range(source, syntax.text_range(source)));

            compilation
                .symbol_graph()?
                .declaration_syntax_anchor(symbol)
                .map(|anchor| compilation.declaration_for_syntax(anchor, cancellation, QueryPriority::Interactive))
                .transpose()?
        }
        _ => Some(compilation.declaration_at(document.source_id, offset, cancellation, QueryPriority::Interactive)?),
    };

    let declaration = match declaration {
        Some(SemanticAvailability::Available(declaration)) => Some(declaration),
        Some(SemanticAvailability::Recovered(declaration)) => declaration,
        Some(SemanticAvailability::Unavailable) | None => None,
    };

    if let Some(record) = declaration.and_then(|declaration| compilation.declaration_table().declaration(declaration))
        && let Some(declared_in) = compilation.source(record.source_id())
    {
        sections.push(format!("```bray\n{}\n```", declaration_label(declared_in, record)));

        if range.is_none() {
            range = editor_range(source, record.span().resolve(source).range());
        }
    }

    match compilation.expression_type_at(document.source_id, offset, cancellation, QueryPriority::Interactive)? {
        SemanticAvailability::Available(result) | SemanticAvailability::Recovered(Some(result)) => {
            let values = compilation.semantic_value_store()?;
            let symbols = compilation.symbol_graph()?;

            if let Some(ty) = format_semantic_type(values, symbols, result.ty()) {
                sections.push(format!("```bray\n{ty}\n```"));
            }
        }
        SemanticAvailability::Recovered(None) | SemanticAvailability::Unavailable => {}
    }

    if sections.is_empty() {
        return Ok(None);
    }

    Ok(Some(Hover {
        contents: MarkupContent { kind: "markdown", value: sections.join("\n\n") },
        range,
    }))
}

pub(super) fn definition(
    document: &DocumentSnapshot,
    position: Position,
    cancellation: &CancellationToken,
) -> Result<Option<Location>, QueryError> {
    let source = source(document)?;
    let offset = offset_for_position(source, position)?;

    let definition =
        document
            .compilation
            .definition_at(document.source_id, offset, cancellation, QueryPriority::Interactive)?;

    let anchor = match definition {
        SemanticAvailability::Available(anchor) | SemanticAvailability::Recovered(Some(anchor)) => anchor,
        SemanticAvailability::Recovered(None) | SemanticAvailability::Unavailable => {
            return Ok(None);
        }
    };

    location_for_anchor(document.compilation.as_ref(), anchor)
        .ok_or(QueryError::MissingLocation(anchor))
        .map(Some)
}

pub(super) fn references(
    document: &DocumentSnapshot,
    position: Position,
    include_declaration: bool,
    cancellation: &CancellationToken,
) -> Result<Vec<Location>, QueryError> {
    let source = source(document)?;
    let offset = offset_for_position(source, position)?;
    let compilation = document.compilation.as_ref();

    let references = compilation.references_at(document.source_id, offset, cancellation, QueryPriority::Interactive)?;

    let references = match references {
        SemanticAvailability::Available(references) | SemanticAvailability::Recovered(Some(references)) => references,
        SemanticAvailability::Recovered(None) | SemanticAvailability::Unavailable => {
            return Ok(Vec::new());
        }
    };

    let definition = if include_declaration {
        None
    } else {
        match compilation.definition_at(document.source_id, offset, cancellation, QueryPriority::Interactive)? {
            SemanticAvailability::Available(anchor) | SemanticAvailability::Recovered(Some(anchor)) => Some(anchor),
            SemanticAvailability::Recovered(None) | SemanticAvailability::Unavailable => None,
        }
    };

    let mut locations = references
        .into_iter()
        .filter(|reference| Some(*reference) != definition)
        .filter_map(|reference| location_for_anchor(compilation, reference))
        .collect::<Vec<_>>();

    locations.sort_by(|left, right| {
        (&left.uri, left.range.start.line, left.range.start.character).cmp(&(
            &right.uri,
            right.range.start.line,
            right.range.start.character,
        ))
    });

    locations.dedup();

    Ok(locations)
}

pub(super) fn document_symbols(
    document: &DocumentSnapshot,
    cancellation: &CancellationToken,
) -> Result<Vec<DocumentSymbol>, QueryError> {
    if cancellation.is_cancelled() {
        return Err(QueryError::Cancelled);
    }

    let source = source(document)?;
    let table = document.compilation.declaration_table();

    Ok(symbols_in_container(source, table, table.root_container(), document.source_id))
}

fn symbols_in_container(
    source: &SourceSnapshot,
    table: &bray_declarations::DeclarationTable,
    container: ContainerId,
    source_id: SourceId,
) -> Vec<DocumentSymbol> {
    let Some(container) = table.container(container) else {
        return Vec::new();
    };

    container
        .declarations()
        .iter()
        .filter_map(|declaration| table.declaration(*declaration))
        .filter(|declaration| declaration.source_id() == source_id)
        .filter_map(|declaration| {
            let name = declaration_name(declaration.name())?;
            let range = editor_range(source, declaration.span().resolve(source).range())?;

            let children = declaration
                .child_container()
                .map(|child| symbols_in_container(source, table, child, source_id))
                .unwrap_or_default();

            Some(DocumentSymbol {
                name,
                detail: declaration.kind().as_str().to_owned(),
                kind: declaration_symbol_kind(declaration.kind()),
                range,
                selection_range: range,
                children,
            })
        })
        .collect()
}
