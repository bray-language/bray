use std::collections::BTreeMap;
use std::collections::btree_map::Entry;

use bray_base::NonEmptySharedStr;
use bray_codegen::{CodegenDebugLocation, CodegenUnit, demanded_debug_sources};
use bray_ir::MirSourceAnchor;
use bray_source::{DocumentPosition, SourceId, SourceSnapshot, TextSize};

use super::super::super::{CodegenPreparationError, Compilation};
use super::super::{ProductDataKind, ProductQueryContext, ProductQueryFailure};

impl Compilation {
    pub(super) fn codegen_debug_locations(
        &self,
        unit: &CodegenUnit,
    ) -> Result<Vec<CodegenDebugLocation>, CodegenPreparationError> {
        let mut sources = BTreeMap::new();

        let generated = DocumentPosition::try_new("generated.bray", 1, 1).expect("the position is valid");

        let mut locations = Vec::new();

        for anchor in demanded_debug_sources(unit) {
            let position = match &anchor {
                MirSourceAnchor::Source(origin) => {
                    let syntax = origin.source_anchor();

                    let (index, file) = match sources.entry(syntax.source_id()) {
                        Entry::Occupied(source) => source.into_mut(),
                        Entry::Vacant(entry) => {
                            let source = self
                                .source(syntax.source_id())
                                .unwrap_or_else(|| panic!("source of {syntax:?} must belong to the compilation"));

                            entry.insert((source.line_index(), debug_source_file(source)))
                        }
                    };

                    let start = self.text_span(syntax.span()).start();

                    let location = index
                        .line_column(start)
                        .ok_or_else(|| missing_source_location(syntax.source_id(), start))?;

                    // The clone shares the name of the file.
                    DocumentPosition::new(file.clone(), location)
                }
                // The clones share the name of the file.
                MirSourceAnchor::ImportedSource { position, .. } => position.clone(),
                MirSourceAnchor::ImportedExecutable(_)
                | MirSourceAnchor::CompilerProvidedCallable(_)
                | MirSourceAnchor::ExecutableHost(_)
                | MirSourceAnchor::GeneratedHelper(_) => generated.clone(),
            };

            locations.push(CodegenDebugLocation::new(anchor, position));
        }

        Ok(locations)
    }
}

fn missing_source_location(source: SourceId, offset: TextSize) -> ProductQueryFailure {
    ProductQueryFailure::missing(
        ProductQueryContext::SourceLocation { source, offset },
        ProductDataKind::SourceLocation,
    )
}

/// Returns the path that a debugger opens.
fn debug_source_file(source: &SourceSnapshot) -> NonEmptySharedStr {
    let origin = source.origin();

    let path = origin
        .file_path()
        .map(|path| path.to_string_lossy().replace('\\', "/"))
        .or_else(|| origin.virtual_name().map(str::to_owned))
        .or_else(|| origin.generated_name().map(str::to_owned))
        .or_else(|| origin.lsp_uri().map(str::to_owned))
        .or_else(|| origin.test_fixture_name().map(str::to_owned))
        .unwrap_or_else(|| format!("source-{}.bray", source.identity().raw()));

    NonEmptySharedStr::try_new(path).unwrap_or_else(|| panic!("the source file {:?} has no path", source.source_id()))
}
