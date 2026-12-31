use bray_source::{RegionKey, SourceLayoutBuilder, TextRange, TextSize};
use bray_symbols::{ModuleOwnerId, ModuleSymbolId, SymbolOrigin};
use bray_syntax::{PathSyntax, SharedTexts, SyntaxKind, SyntaxToken};
use bray_testing::{test_source_at, test_source_store};

use crate::BindingQueryContext;

pub(super) fn source_module<C: BindingQueryContext + ?Sized>(binding_context: &C) -> (ModuleSymbolId, ModuleOwnerId) {
    let Some(module) = binding_context
        .symbols()
        .modules()
        .iter()
        .find(|module| module.origin() == SymbolOrigin::Source)
    else {
        panic!("test graph must contain one source module");
    };

    (module.id(), module.owner())
}

pub(super) fn path(text: &str) -> PathSyntax {
    let sources = test_source_store([text]);
    let snapshot = test_source_at(&sources, 0).clone();

    // A path alone is no source that the parser accepts, so its text is one token.
    snapshot.publish_layout(|previous| {
        let mut layout = SourceLayoutBuilder::default();

        layout.start_region(RegionKey::new(0, false));
        layout.push_token(text_range(0, text.len()), snapshot.text_len());

        layout.build(previous)
    });

    let mut builder = PathSyntax::builder(snapshot);
    let mut start = 0;

    for (index, name) in text.split('.').enumerate() {
        if index > 0 {
            builder.push_dot_token(token(SyntaxKind::DotToken, start, "."));
            start += 1;
        }

        builder.push_identifier_token(token(SyntaxKind::IdentifierToken, start, name));
        start += name.len();
    }

    builder.build()
}

pub(super) fn text_range(start: usize, end: usize) -> TextRange {
    let (Ok(start), Ok(end)) = (u32::try_from(start), u32::try_from(end)) else {
        panic!("test path offsets must fit in TextSize");
    };

    TextRange::new(TextSize::new(start), TextSize::new(end))
}

pub(super) fn token(kind: SyntaxKind, start: usize, text: &str) -> SyntaxToken {
    SyntaxToken::new(kind, text_range(start, start).start(), text, &mut SharedTexts::default())
}
