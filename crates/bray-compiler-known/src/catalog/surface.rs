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

    /// Returns signature-owned child metadata derived from the generated syntax tree.
    pub fn signature(&self) -> CatalogDeclarationSignature {
        declaration_signature(self.syntax.events())
    }
}

/// The kind of one written generic parameter in generated declaration syntax.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum CatalogGenericParameterKind {
    /// A generic type parameter.
    Type,
    /// A generic constant parameter.
    Const,
}

/// One written generic parameter in generated declaration syntax.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct CatalogGenericParameter {
    kind: CatalogGenericParameterKind,
    name: String,
}

impl CatalogGenericParameter {
    /// Returns the parameter category.
    pub const fn kind(&self) -> CatalogGenericParameterKind {
        self.kind
    }

    /// Returns the declared parameter spelling.
    pub fn name(&self) -> &str {
        &self.name
    }
}

/// A name in the heading of an implementation that is a parameter of it unless a declaration has the name.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct CatalogImplementationParameterCandidate {
    name: String,
    kind: CatalogGenericParameterKind,
    argument_of: Option<(String, usize)>,
}

impl CatalogImplementationParameterCandidate {
    /// Returns the written name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Returns the category that the written form gives.
    pub const fn kind(&self) -> CatalogGenericParameterKind {
        self.kind
    }

    /// Returns the declaration that the name is a whole generic argument of, with the position of that argument. The
    /// parameter that the declaration has there decides the category, because a type and a constant are written alike.
    pub fn argument_of(&self) -> Option<(&str, usize)> {
        self.argument_of
            .as_ref()
            .map(|(declaration, ordinal)| (declaration.as_str(), *ordinal))
    }
}

/// The signature-owned child shape of one generated declaration surface.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct CatalogDeclarationSignature {
    generic_parameters: Box<[CatalogGenericParameter]>,
    implementation_parameter_candidates: Box<[CatalogImplementationParameterCandidate]>,
    callable_parameters: Box<[String]>,
    predicate_parameters: Box<[String]>,
    is_static: bool,
    is_mutable: bool,
    is_positional: bool,
}

impl CatalogDeclarationSignature {
    /// Returns written generic parameters in source order.
    pub fn generic_parameters(&self) -> &[CatalogGenericParameter] {
        &self.generic_parameters
    }

    /// Returns names that may become inferred parameters of an implementation.
    pub fn implementation_parameter_candidates(&self) -> &[CatalogImplementationParameterCandidate] {
        &self.implementation_parameter_candidates
    }

    /// Returns callable parameter names in declaration order.
    pub fn callable_parameters(&self) -> &[String] {
        &self.callable_parameters
    }

    /// Returns predicate parameter names in declaration order.
    pub fn predicate_parameters(&self) -> &[String] {
        &self.predicate_parameters
    }

    /// Returns whether the declaration carries a static modifier.
    pub const fn is_static(&self) -> bool {
        self.is_static
    }

    /// Returns whether the declaration carries a direct `mut` modifier.
    pub const fn is_mutable(&self) -> bool {
        self.is_mutable
    }

    /// Returns whether the declaration carries a direct `pos` modifier.
    pub const fn is_positional(&self) -> bool {
        self.is_positional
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

fn declaration_signature<'text>(
    events: impl IntoIterator<Item = PreparsedSyntaxEvent<'text>>,
) -> CatalogDeclarationSignature {
    let mut events = events.into_iter().peekable();

    let is_implementation = matches!(
        events.peek(),
        Some(PreparsedSyntaxEvent::EnterNode(
            SyntaxKind::InherentImplementationDeclaration
                | SyntaxKind::NamedTraitImplementationDeclaration
                | SyntaxKind::UnnamedTraitImplementationDeclaration
        ))
    );

    let mut generic_parameters = Vec::new();
    let mut implementation_parameter_candidates = Vec::new();
    let mut callable_parameters = Vec::new();
    let mut predicate_parameters = Vec::new();
    let mut depth = 0_u32;
    let mut generic_list_depth = None;
    let mut generic_parameter = None;
    let mut parameter_list_depth = None;
    let mut predicate_parameter_list_depth = None;
    let mut callable_parameter_depth = None;
    let mut predicate_parameter_depth = None;
    let mut mutable_modifier_depth = None;
    let mut is_static = false;
    let mut is_mutable = false;
    let mut is_positional = false;
    let mut nodes = Vec::new();
    let mut path = None;
    let mut argument_lists: Vec<(Option<String>, usize)> = Vec::new();

    for event in events {
        match event {
            PreparsedSyntaxEvent::EnterNode(kind) => {
                depth = depth.saturating_add(1);
                nodes.push(kind);

                // The last path before a list of generic arguments names the declaration that takes them.
                if kind == SyntaxKind::GenericArgumentList {
                    argument_lists.push((path.take(), 0));
                }

                match (kind, depth) {
                    (SyntaxKind::GenericParameterList, 2) => generic_list_depth = Some(depth),
                    (SyntaxKind::ParameterList, 2) => parameter_list_depth = Some(depth),
                    (SyntaxKind::PredicateParameterList, 2) => {
                        predicate_parameter_list_depth = Some(depth);
                    }
                    (SyntaxKind::FieldModifiers | SyntaxKind::PayloadFieldModifiers, _) => {
                        mutable_modifier_depth = Some(depth);
                    }
                    (SyntaxKind::GenericTypeParameter, 3) if generic_list_depth == Some(2) => {
                        generic_parameter = Some((CatalogGenericParameterKind::Type, depth));
                    }
                    (SyntaxKind::GenericConstParameter, 3) if generic_list_depth == Some(2) => {
                        generic_parameter = Some((CatalogGenericParameterKind::Const, depth));
                    }
                    (SyntaxKind::Parameter, 3) if parameter_list_depth == Some(2) => {
                        callable_parameter_depth = Some(depth);
                    }
                    (SyntaxKind::PredicateParameter, 3) if predicate_parameter_list_depth == Some(2) => {
                        predicate_parameter_depth = Some(depth);
                    }
                    _ => {}
                }
            }
            PreparsedSyntaxEvent::Token { kind, text } => {
                let is_identifier = kind == SyntaxKind::IdentifierToken;

                is_static |= depth <= 2 && kind == SyntaxKind::StaticKeyword;

                is_mutable |= mutable_modifier_depth == Some(depth) && kind == SyntaxKind::MutKeyword;

                is_positional |= mutable_modifier_depth == Some(depth) && kind == SyntaxKind::PosKeyword;

                if is_identifier && let Some((parameter, _)) = generic_parameter.take() {
                    generic_parameters.push(CatalogGenericParameter { kind: parameter, name: text.to_owned() });
                }

                if is_identifier && callable_parameter_depth.is_some() {
                    callable_parameters.push(text.to_owned());
                    callable_parameter_depth = None;
                }

                if is_identifier && predicate_parameter_depth.is_some() {
                    predicate_parameters.push(text.to_owned());
                    predicate_parameter_depth = None;
                }

                let candidate_kind = is_implementation.then(|| implementation_parameter_kind(&nodes)).flatten();

                if is_identifier
                    && let Some(candidate_kind) = candidate_kind
                    && !implementation_parameter_candidates
                        .iter()
                        .any(|candidate: &CatalogImplementationParameterCandidate| candidate.name == text)
                {
                    let argument_of = nodes
                        .ends_with(&[
                            SyntaxKind::GenericArgument,
                            SyntaxKind::TypeExpression,
                            SyntaxKind::Path,
                        ])
                        .then(|| argument_lists.last())
                        .flatten()
                        .and_then(|(declaration, ordinal)| Some((declaration.clone()?, *ordinal)));

                    implementation_parameter_candidates.push(CatalogImplementationParameterCandidate {
                        name: text.to_owned(),
                        kind: candidate_kind,
                        argument_of,
                    });
                }

                if is_identifier && nodes.last() == Some(&SyntaxKind::Path) {
                    path = Some(text.to_owned());
                }
            }
            PreparsedSyntaxEvent::ExitNode(kind) => {
                if kind == SyntaxKind::GenericArgumentList {
                    argument_lists.pop();
                }

                if kind == SyntaxKind::GenericArgument
                    && let Some((_, ordinal)) = argument_lists.last_mut()
                {
                    *ordinal += 1;
                }

                if kind == SyntaxKind::GenericParameterList && generic_list_depth == Some(depth) {
                    generic_list_depth = None;
                }

                if kind == SyntaxKind::ParameterList && parameter_list_depth == Some(depth) {
                    parameter_list_depth = None;
                }

                if kind == SyntaxKind::Parameter && callable_parameter_depth == Some(depth) {
                    callable_parameter_depth = None;
                }

                if kind == SyntaxKind::PredicateParameter && predicate_parameter_depth == Some(depth) {
                    predicate_parameter_depth = None;
                }

                if kind == SyntaxKind::PredicateParameterList && predicate_parameter_list_depth == Some(depth) {
                    predicate_parameter_list_depth = None;
                }

                if matches!(kind, SyntaxKind::FieldModifiers | SyntaxKind::PayloadFieldModifiers)
                    && mutable_modifier_depth == Some(depth)
                {
                    mutable_modifier_depth = None;
                }

                if generic_parameter.is_some_and(|(_, parameter_depth)| parameter_depth == depth) {
                    generic_parameter = None;
                }

                depth = depth.saturating_sub(1);
                nodes.pop();
            }
        }
    }

    CatalogDeclarationSignature {
        generic_parameters: generic_parameters.into_boxed_slice(),
        implementation_parameter_candidates: implementation_parameter_candidates.into_boxed_slice(),
        callable_parameters: callable_parameters.into_boxed_slice(),
        predicate_parameters: predicate_parameters.into_boxed_slice(),
        is_static,
        is_mutable,
        is_positional,
    }
}

/// Returns the parameter kind of a name written in an implementation subject or a generic argument, such as `T` in
/// `T?` or `N` in `[T; N]`. Only a type path or a name in a constant counts: a callable parameter name or a member
/// name is not a parameter.
fn implementation_parameter_kind(nodes: &[SyntaxKind]) -> Option<CatalogGenericParameterKind> {
    let region = nodes
        .iter()
        .position(|kind| matches!(kind, SyntaxKind::ImplementationSubject | SyntaxKind::GenericArgument))?;

    match &nodes[region + 1..] {
        [.., SyntaxKind::TypeExpression, SyntaxKind::Path] => Some(CatalogGenericParameterKind::Type),
        inside @ [.., SyntaxKind::AccessExpression] if inside.contains(&SyntaxKind::Expression) => {
            Some(CatalogGenericParameterKind::Const)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::{CatalogGenericParameterKind, declaration_signature};
    use bray_syntax::{PreparsedSyntaxEvent, SyntaxKind};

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

    #[test]
    fn signature_scanning_ignores_nested_callable_modifiers() {
        let direct = declaration_signature([
            PreparsedSyntaxEvent::EnterNode(SyntaxKind::FunctionDeclaration),
            PreparsedSyntaxEvent::EnterNode(SyntaxKind::FunctionModifiers),
            token(SyntaxKind::StaticKeyword, "static"),
            PreparsedSyntaxEvent::ExitNode(SyntaxKind::FunctionModifiers),
            PreparsedSyntaxEvent::ExitNode(SyntaxKind::FunctionDeclaration),
        ]);

        let nested = declaration_signature([
            PreparsedSyntaxEvent::EnterNode(SyntaxKind::CallableContractDeclaration),
            PreparsedSyntaxEvent::EnterNode(SyntaxKind::TypeExpression),
            PreparsedSyntaxEvent::EnterNode(SyntaxKind::CallableModifiers),
            token(SyntaxKind::StaticKeyword, "static"),
            PreparsedSyntaxEvent::ExitNode(SyntaxKind::CallableModifiers),
            PreparsedSyntaxEvent::ExitNode(SyntaxKind::TypeExpression),
            PreparsedSyntaxEvent::ExitNode(SyntaxKind::CallableContractDeclaration),
        ]);

        assert!(direct.is_static());
        assert!(!nested.is_static());
    }

    #[test]
    fn signature_scanning_distinguishes_field_mutability_from_nested_borrows() {
        let mutable_field = declaration_signature([
            PreparsedSyntaxEvent::EnterNode(SyntaxKind::StructFieldDeclaration),
            PreparsedSyntaxEvent::EnterNode(SyntaxKind::FieldModifiers),
            token(SyntaxKind::MutKeyword, "mut"),
            PreparsedSyntaxEvent::ExitNode(SyntaxKind::FieldModifiers),
            PreparsedSyntaxEvent::ExitNode(SyntaxKind::StructFieldDeclaration),
        ]);

        let borrowed_field = declaration_signature([
            PreparsedSyntaxEvent::EnterNode(SyntaxKind::StructFieldDeclaration),
            PreparsedSyntaxEvent::EnterNode(SyntaxKind::TypeExpression),
            token(SyntaxKind::MutKeyword, "mut"),
            PreparsedSyntaxEvent::ExitNode(SyntaxKind::TypeExpression),
            PreparsedSyntaxEvent::ExitNode(SyntaxKind::StructFieldDeclaration),
        ]);

        assert!(mutable_field.is_mutable());
        assert!(!borrowed_field.is_mutable());
    }

    #[test]
    fn signature_scanning_retains_generic_names_and_combined_order() {
        let signature = declaration_signature([
            PreparsedSyntaxEvent::EnterNode(SyntaxKind::StructDeclaration),
            PreparsedSyntaxEvent::EnterNode(SyntaxKind::GenericParameterList),
            PreparsedSyntaxEvent::EnterNode(SyntaxKind::GenericTypeParameter),
            token(SyntaxKind::IdentifierToken, "T"),
            PreparsedSyntaxEvent::ExitNode(SyntaxKind::GenericTypeParameter),
            PreparsedSyntaxEvent::EnterNode(SyntaxKind::GenericConstParameter),
            token(SyntaxKind::IdentifierToken, "N"),
            PreparsedSyntaxEvent::ExitNode(SyntaxKind::GenericConstParameter),
            PreparsedSyntaxEvent::ExitNode(SyntaxKind::GenericParameterList),
            PreparsedSyntaxEvent::ExitNode(SyntaxKind::StructDeclaration),
        ]);

        assert_eq!(signature.generic_parameters().len(), 2);
        assert_eq!(signature.generic_parameters()[0].name(), "T");

        assert_eq!(signature.generic_parameters()[0].kind(), CatalogGenericParameterKind::Type);

        assert_eq!(signature.generic_parameters()[1].name(), "N");

        assert_eq!(signature.generic_parameters()[1].kind(), CatalogGenericParameterKind::Const);
    }

    #[test]
    fn signature_scanning_collects_names_in_type_form_subjects() {
        let enter = PreparsedSyntaxEvent::EnterNode;
        let exit = PreparsedSyntaxEvent::ExitNode;

        // The subject `[T; N]` with a callable parameter name that is not a parameter.
        let signature = declaration_signature([
            enter(SyntaxKind::NamedTraitImplementationDeclaration),
            enter(SyntaxKind::ImplementationSubject),
            enter(SyntaxKind::TypeExpression),
            enter(SyntaxKind::TypeExpression),
            enter(SyntaxKind::Path),
            token(SyntaxKind::IdentifierToken, "T"),
            exit(SyntaxKind::Path),
            exit(SyntaxKind::TypeExpression),
            enter(SyntaxKind::Expression),
            enter(SyntaxKind::PrimaryExpression),
            enter(SyntaxKind::AccessExpression),
            token(SyntaxKind::IdentifierToken, "N"),
            exit(SyntaxKind::AccessExpression),
            exit(SyntaxKind::PrimaryExpression),
            exit(SyntaxKind::Expression),
            enter(SyntaxKind::ParameterList),
            enter(SyntaxKind::Parameter),
            token(SyntaxKind::IdentifierToken, "value"),
            exit(SyntaxKind::Parameter),
            exit(SyntaxKind::ParameterList),
            exit(SyntaxKind::TypeExpression),
            exit(SyntaxKind::ImplementationSubject),
            exit(SyntaxKind::NamedTraitImplementationDeclaration),
        ]);

        let candidates = signature
            .implementation_parameter_candidates()
            .iter()
            .map(|candidate| (candidate.name(), candidate.kind()))
            .collect::<Vec<_>>();

        assert_eq!(
            candidates,
            [
                ("T", CatalogGenericParameterKind::Type),
                ("N", CatalogGenericParameterKind::Const)
            ]
        );
    }

    #[test]
    fn signature_scanning_retains_only_implementation_head_candidates() {
        let implementation = declaration_signature([
            PreparsedSyntaxEvent::EnterNode(SyntaxKind::NamedTraitImplementationDeclaration),
            PreparsedSyntaxEvent::EnterNode(SyntaxKind::GenericArgument),
            PreparsedSyntaxEvent::EnterNode(SyntaxKind::TypeExpression),
            PreparsedSyntaxEvent::EnterNode(SyntaxKind::Path),
            token(SyntaxKind::IdentifierToken, "T"),
            PreparsedSyntaxEvent::ExitNode(SyntaxKind::Path),
            PreparsedSyntaxEvent::ExitNode(SyntaxKind::TypeExpression),
            PreparsedSyntaxEvent::ExitNode(SyntaxKind::GenericArgument),
            PreparsedSyntaxEvent::ExitNode(SyntaxKind::NamedTraitImplementationDeclaration),
        ]);

        let callable = declaration_signature([
            PreparsedSyntaxEvent::EnterNode(SyntaxKind::FunctionDeclaration),
            PreparsedSyntaxEvent::EnterNode(SyntaxKind::GenericArgument),
            PreparsedSyntaxEvent::EnterNode(SyntaxKind::TypeExpression),
            token(SyntaxKind::IdentifierToken, "T"),
            PreparsedSyntaxEvent::ExitNode(SyntaxKind::TypeExpression),
            PreparsedSyntaxEvent::ExitNode(SyntaxKind::GenericArgument),
            PreparsedSyntaxEvent::ExitNode(SyntaxKind::FunctionDeclaration),
        ]);

        let [candidate] = implementation.implementation_parameter_candidates() else {
            panic!("implementation head should retain one inferred parameter candidate");
        };

        assert_eq!(candidate.name(), "T");
        assert_eq!(candidate.kind(), CatalogGenericParameterKind::Type);
        assert!(callable.implementation_parameter_candidates().is_empty());
    }

    fn token(kind: SyntaxKind, text: &str) -> PreparsedSyntaxEvent<'_> {
        PreparsedSyntaxEvent::Token { kind, text }
    }
}
