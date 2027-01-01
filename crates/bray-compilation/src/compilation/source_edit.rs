use bray_parser::SourceUnitSyntaxResult;
use bray_source::{SourceId, SourceSnapshot};
use bray_syntax::{ChangedRegions, SyntaxTree};

use super::state::{CompilationState, ParsedSource, surface_tree};
use crate::fact::{CompilationFactKey, SourceEdit};
use crate::profile::ProfileSession;

/// The syntax of a source whose text an update replaces.
pub(super) struct EditedSource {
    source: SourceId,
    syntax: ParsedSource,
    /// The new surface, if the previous snapshot has one.
    surface: Option<SyntaxTree>,
}

/// Parses the changed sources whose previous version was parsed too, so that both can be compared.
pub(super) fn edited_sources(
    previous: &CompilationState,
    updated: &CompilationState,
    profile: Option<&ProfileSession>,
) -> Vec<(SourceEdit, EditedSource)> {
    updated
        .sources
        .iter()
        .filter_map(|source| {
            let index = source.source_id().to_index()?;
            let previous_source = previous.sources.get(source.source_id())?;

            if previous_source == source {
                return None;
            }

            let previous_syntax = previous.source_unit_syntax.get(index)?.get()?;

            source.continue_regions(previous_source);

            let syntax = ParsedSource::new(source, profile);
            let source_unit = syntax.result().source_unit();
            let mut changed = source_unit.changed_regions(previous_syntax.result().source_unit());

            // A syntax error has a place in the text, so nothing with one stays the same.
            add_broken_regions(source, syntax.result(), &mut changed);
            add_broken_regions(previous_source, previous_syntax.result(), &mut changed);

            let surface = previous.surface_syntax[index].get().map(|_| surface_tree(source_unit));

            let source = source.source_id();

            Some((SourceEdit { source, changed }, EditedSource { source, syntax, surface }))
        })
        .collect()
}

fn add_broken_regions(source: &SourceSnapshot, syntax: &SourceUnitSyntaxResult, changed: &mut ChangedRegions) {
    let layout = source.layout();

    for diagnostic in syntax.diagnostics().iter() {
        match diagnostic.primary_span() {
            Some(span) => layout
                .touched_regions(span.resolve(source).range())
                .for_each(|region| changed.insert(region)),
            None => layout.regions().numbers().for_each(|region| changed.insert(region)),
        }
    }
}

/// Fills in the syntax that the update has made to compare the sources, so no result holds on to the old text.
pub(super) fn replace_edited_syntax(updated: &mut CompilationState, edited: Vec<EditedSource>) {
    for EditedSource { source, syntax, surface } in edited {
        let index = source.to_index().expect("an edited source has a cache");

        updated.source_unit_syntax[index] = updated
            .fact_runtime
            .recorded_cell(CompilationFactKey::SourceUnitSyntax(source), syntax);

        if let Some(surface) = surface {
            updated.surface_syntax[index] = updated
                .fact_runtime
                .recorded_cell(CompilationFactKey::SurfaceSyntax(source), surface);
        }
    }
}
