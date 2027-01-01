use std::borrow::Cow;

use bray_source::{SourceId, SourceIdentity};
use bray_syntax::{PreparsedSyntaxEvent, PreparsedSyntaxFragment, PreparsedSyntaxFragmentError, SyntaxKind};

use super::{CatalogDeclarationKind, CatalogDeclarationSurface, CatalogSourceAnchor, CatalogTypeSurface};

/// One structural element of a pre-parsed catalog surface, without its text.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(super) enum CatalogSurfaceElement {
    EnterNode(SyntaxKind),
    /// A token with the byte length of its text.
    Token(SyntaxKind, u16),
    ExitNode(SyntaxKind),
}

/// The pre-parsed syntax of one surface.
///
/// The generated catalog holds tens of thousands of elements. They contain no pointers, because the loader would
/// rewrite each one whenever the compiler starts.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(super) struct CatalogSurfaceSyntax {
    text: Cow<'static, str>,
    elements: Cow<'static, [CatalogSurfaceElement]>,
}

impl CatalogSurfaceSyntax {
    pub(super) const fn from_static(text: &'static str, elements: &'static [CatalogSurfaceElement]) -> Self {
        Self {
            text: Cow::Borrowed(text),
            elements: Cow::Borrowed(elements),
        }
    }

    #[cfg(any(test, feature = "generation"))]
    pub(super) const fn empty() -> Self {
        Self::from_static("", &[])
    }

    #[cfg(any(test, feature = "generation"))]
    pub(super) fn push(&mut self, event: PreparsedSyntaxEvent<'_>) {
        let element = match event {
            PreparsedSyntaxEvent::EnterNode(kind) => CatalogSurfaceElement::EnterNode(kind),
            PreparsedSyntaxEvent::Token { kind, text } => {
                self.text.to_mut().push_str(text);

                CatalogSurfaceElement::Token(
                    kind,
                    u16::try_from(text.len()).expect("catalog tokens are shorter than 64 KiB"),
                )
            }
            PreparsedSyntaxEvent::ExitNode(kind) => CatalogSurfaceElement::ExitNode(kind),
        };

        self.elements.to_mut().push(element);
    }

    #[cfg(any(test, feature = "generation"))]
    pub(super) fn text(&self) -> &str {
        &self.text
    }

    #[cfg(any(test, feature = "generation"))]
    pub(super) fn elements(&self) -> &[CatalogSurfaceElement] {
        &self.elements
    }

    fn events(&self) -> impl Iterator<Item = PreparsedSyntaxEvent<'_>> {
        let mut rest = self.text.as_ref();

        self.elements.iter().map(move |element| match *element {
            CatalogSurfaceElement::EnterNode(kind) => PreparsedSyntaxEvent::EnterNode(kind),
            CatalogSurfaceElement::Token(kind, length) => {
                let (text, after) = rest.split_at(usize::from(length));

                rest = after;

                PreparsedSyntaxEvent::Token { kind, text }
            }
            CatalogSurfaceElement::ExitNode(kind) => PreparsedSyntaxEvent::ExitNode(kind),
        })
    }
}

/// Pre-parsed source-independent syntax for one declaration surface.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct CatalogDeclarationSurfaceSyntax {
    pub(super) surface: CatalogDeclarationSurface,
    pub(super) kind: CatalogDeclarationKind,
    pub(super) syntax: CatalogSurfaceSyntax,
}

impl CatalogDeclarationSurfaceSyntax {
    /// Returns the catalog surface identified by this syntax record.
    pub const fn surface(&self) -> CatalogDeclarationSurface {
        self.surface
    }

    /// Returns the parsed declaration category.
    pub const fn kind(&self) -> CatalogDeclarationKind {
        self.kind
    }

    /// Returns balanced node and token events in source order.
    pub fn events(&self) -> impl Iterator<Item = PreparsedSyntaxEvent<'_>> {
        self.syntax.events()
    }

    /// Reconstructs the generated declaration as ordinary typed Bray syntax.
    pub fn syntax_fragment(&self) -> Result<PreparsedSyntaxFragment, PreparsedSyntaxFragmentError> {
        preparsed_fragment(self.surface.anchor(), &self.syntax)
    }

    /// Returns the generated source ID of this surface's syntax.
    pub fn source_id(&self) -> SourceId {
        surface_source_ordinal(self.surface.anchor())
            .and_then(SourceId::generated)
            .expect("a generated catalog surface has a representable source ID")
    }

    /// Returns the number of nodes in this surface's syntax.
    pub fn node_count(&self) -> usize {
        self.syntax
            .elements
            .iter()
            .filter(|element| matches!(element, CatalogSurfaceElement::EnterNode(_)))
            .count()
    }
}

/// Pre-parsed source-independent syntax for one type-expression surface.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct CatalogTypeSurfaceSyntax {
    pub(super) surface: CatalogTypeSurface,
    pub(super) syntax: CatalogSurfaceSyntax,
}

impl CatalogTypeSurfaceSyntax {
    /// Returns the catalog surface identified by this syntax record.
    pub const fn surface(&self) -> CatalogTypeSurface {
        self.surface
    }

    /// Returns balanced node and token events in source order.
    pub fn events(&self) -> impl Iterator<Item = PreparsedSyntaxEvent<'_>> {
        self.syntax.events()
    }

    /// Reconstructs the generated type expression as ordinary typed Bray syntax.
    pub fn syntax_fragment(&self) -> Result<PreparsedSyntaxFragment, PreparsedSyntaxFragmentError> {
        preparsed_fragment(self.surface.anchor(), &self.syntax)
    }
}

/// Bits of a catalog surface's generated source ordinal that hold its start offset in its catalog file.
const SURFACE_START_BITS: u32 = 20;

/// Returns the generated source ordinal of one surface. Each surface is its own generated source, named by its catalog
/// file and the offset where it starts there, so an anchor in its syntax names exactly one node of one surface.
fn surface_source_ordinal(anchor: CatalogSourceAnchor) -> Option<u32> {
    let start = u32::from(anchor.range().start());

    let file = anchor
        .source()
        .raw()
        .checked_mul(1 << SURFACE_START_BITS)
        .filter(|_| start < 1 << SURFACE_START_BITS)?;

    Some(file | start)
}

fn preparsed_fragment(
    anchor: CatalogSourceAnchor,
    syntax: &CatalogSurfaceSyntax,
) -> Result<PreparsedSyntaxFragment, PreparsedSyntaxFragmentError> {
    let source = surface_source_ordinal(anchor).ok_or(PreparsedSyntaxFragmentError::GeneratedSourceIdOutOfRange)?;

    let source_id = SourceId::generated(source).ok_or(PreparsedSyntaxFragmentError::GeneratedSourceIdOutOfRange)?;

    let identity =
        SourceIdentity::generated(source).ok_or(PreparsedSyntaxFragmentError::GeneratedSourceIdOutOfRange)?;

    PreparsedSyntaxFragment::try_new(source_id, identity, "generated-catalog-surface", syntax.events())
}

#[cfg(test)]
mod tests {
    use crate::COMPILER_KNOWN_CATALOG;

    #[test]
    fn reconstructed_surfaces_use_the_generated_source_domain() {
        let Some(surface) = COMPILER_KNOWN_CATALOG.declaration_surfaces().first() else {
            panic!("generated catalog must contain declaration surfaces");
        };

        let fragment = match surface.syntax_fragment() {
            Ok(fragment) => fragment,
            Err(error) => panic!("generated catalog surface must reconstruct: {error:?}"),
        };

        assert!(fragment.source().source_id().is_generated());
        assert_eq!(fragment.source().source_id().to_index(), None);
        assert!(fragment.source().identity().is_generated());
    }
}
