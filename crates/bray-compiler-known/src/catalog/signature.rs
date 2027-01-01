use std::borrow::Cow;

#[cfg(any(test, feature = "generation"))]
use bray_syntax::{PreparsedSyntaxEvent, SyntaxKind};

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
    pub(super) kind: CatalogGenericParameterKind,
    pub(super) name: Cow<'static, str>,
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
    pub(super) name: Cow<'static, str>,
    pub(super) kind: CatalogGenericParameterKind,
    pub(super) argument_of: Option<(Cow<'static, str>, usize)>,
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
            .map(|(declaration, ordinal)| (declaration.as_ref(), *ordinal))
    }
}

/// What the syntax of a compiler-known declaration says about the symbols that it declares.
///
/// The generator reads it from the syntax, so that no compilation has to.
#[derive(Clone, Debug, Default, Eq, Hash, PartialEq)]
pub struct CatalogDeclarationSignature {
    pub(super) name: Option<Cow<'static, str>>,
    pub(super) generic_parameters: Cow<'static, [CatalogGenericParameter]>,
    pub(super) implementation_parameter_candidates: Cow<'static, [CatalogImplementationParameterCandidate]>,
    pub(super) implemented_trait: Option<Cow<'static, str>>,
    pub(super) callable_parameters: Cow<'static, [Cow<'static, str>]>,
    pub(super) predicate_parameters: Cow<'static, [Cow<'static, str>]>,
    pub(super) is_internal: bool,
    pub(super) is_static: bool,
    pub(super) is_mutable: bool,
    pub(super) is_positional: bool,
}

impl CatalogDeclarationSignature {
    /// Returns the first name in the declaration, which is its own unless it is a declaration without a name.
    pub fn first_name(&self) -> Option<&str> {
        self.name.as_deref()
    }

    /// Returns written generic parameters in source order.
    pub fn generic_parameters(&self) -> &[CatalogGenericParameter] {
        &self.generic_parameters
    }

    /// Returns names that may become inferred parameters of an implementation.
    pub fn implementation_parameter_candidates(&self) -> &[CatalogImplementationParameterCandidate] {
        &self.implementation_parameter_candidates
    }

    /// Returns the name of the trait that an implementation implements.
    pub fn implemented_trait(&self) -> Option<&str> {
        self.implemented_trait.as_deref()
    }

    /// Returns callable parameter names in declaration order.
    pub fn callable_parameters(&self) -> &[Cow<'static, str>] {
        &self.callable_parameters
    }

    /// Returns predicate parameter names in declaration order.
    pub fn predicate_parameters(&self) -> &[Cow<'static, str>] {
        &self.predicate_parameters
    }

    /// Returns whether the declaration is hidden from ordinary source lookup.
    pub const fn is_internal(&self) -> bool {
        self.is_internal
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

#[cfg(any(test, feature = "generation"))]
pub(super) fn declaration_signature<'text>(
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

    let mut name = None;
    let mut directives = 0_usize;
    let mut generic_parameters = Vec::new();
    let mut implementation_parameter_candidates = Vec::new();
    let mut implemented_trait = None;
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
    let mut is_internal = false;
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
                directives += usize::from(is_directives(kind));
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

                // Directives name themselves.
                if is_identifier && directives == 0 && name.is_none() {
                    name = Some(text.to_owned().into());
                }

                is_internal |= kind == SyntaxKind::InternalKeyword;

                is_static |= depth <= 2 && kind == SyntaxKind::StaticKeyword;

                is_mutable |= mutable_modifier_depth == Some(depth) && kind == SyntaxKind::MutKeyword;

                is_positional |= mutable_modifier_depth == Some(depth) && kind == SyntaxKind::PosKeyword;

                if is_identifier && let Some((parameter, _)) = generic_parameter.take() {
                    generic_parameters.push(CatalogGenericParameter { kind: parameter, name: text.to_owned().into() });
                }

                if is_identifier && callable_parameter_depth.is_some() {
                    callable_parameters.push(text.to_owned().into());
                    callable_parameter_depth = None;
                }

                if is_identifier && predicate_parameter_depth.is_some() {
                    predicate_parameters.push(text.to_owned().into());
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
                        .and_then(|(declaration, ordinal)| Some((declaration.clone()?.into(), *ordinal)));

                    implementation_parameter_candidates.push(CatalogImplementationParameterCandidate {
                        name: text.to_owned().into(),
                        kind: candidate_kind,
                        argument_of,
                    });
                }

                // The last name of the path is the one of the trait itself.
                if is_identifier && matches!(nodes[..], [_, SyntaxKind::TraitApplication, SyntaxKind::Path]) {
                    implemented_trait = Some(text.to_owned().into());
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
                directives -= usize::from(is_directives(kind));
                nodes.pop();
            }
        }
    }

    CatalogDeclarationSignature {
        name,
        generic_parameters: generic_parameters.into(),
        implementation_parameter_candidates: implementation_parameter_candidates.into(),
        implemented_trait,
        callable_parameters: callable_parameters.into(),
        predicate_parameters: predicate_parameters.into(),
        is_internal,
        is_static,
        is_mutable,
        is_positional,
    }
}

#[cfg(any(test, feature = "generation"))]
const fn is_directives(kind: SyntaxKind) -> bool {
    matches!(
        kind,
        SyntaxKind::CallableDirectives
            | SyntaxKind::FunctionDirectives
            | SyntaxKind::ModuleDirectives
            | SyntaxKind::StaticDirectives
            | SyntaxKind::TypeDirectives
            | SyntaxKind::VariantDirectives
    )
}

/// Returns the parameter kind of a name written in an implementation subject or a generic argument, such as `T` in
/// `T?` or `N` in `[T; N]`. Only a type path or a name in a constant counts: a callable parameter name or a member
/// name is not a parameter.
#[cfg(any(test, feature = "generation"))]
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

    #[test]
    fn signature_scanning_finds_the_name_the_trait_and_the_visibility() {
        let enter = PreparsedSyntaxEvent::EnterNode;
        let exit = PreparsedSyntaxEvent::ExitNode;

        let implementation = declaration_signature([
            enter(SyntaxKind::NamedTraitImplementationDeclaration),
            token(SyntaxKind::IdentifierToken, "TextWriter"),
            enter(SyntaxKind::ImplementationSubject),
            token(SyntaxKind::IdentifierToken, "Text"),
            exit(SyntaxKind::ImplementationSubject),
            enter(SyntaxKind::TraitApplication),
            enter(SyntaxKind::Path),
            token(SyntaxKind::IdentifierToken, "io"),
            token(SyntaxKind::IdentifierToken, "Writer"),
            exit(SyntaxKind::Path),
            enter(SyntaxKind::GenericArgumentList),
            enter(SyntaxKind::Path),
            token(SyntaxKind::IdentifierToken, "Bytes"),
            exit(SyntaxKind::Path),
            exit(SyntaxKind::GenericArgumentList),
            exit(SyntaxKind::TraitApplication),
            exit(SyntaxKind::NamedTraitImplementationDeclaration),
        ]);

        assert_eq!(implementation.first_name(), Some("TextWriter"));
        assert_eq!(implementation.implemented_trait(), Some("Writer"));
        assert!(!implementation.is_internal());

        let hidden = declaration_signature([
            enter(SyntaxKind::StructDeclaration),
            enter(SyntaxKind::TypeDirectives),
            token(SyntaxKind::IdentifierToken, "parts"),
            exit(SyntaxKind::TypeDirectives),
            token(SyntaxKind::InternalKeyword, "internal"),
            token(SyntaxKind::IdentifierToken, "Cursor"),
            exit(SyntaxKind::StructDeclaration),
        ]);

        assert_eq!(hidden.first_name(), Some("Cursor"));
        assert_eq!(hidden.implemented_trait(), None);
        assert!(hidden.is_internal());
    }

    fn token(kind: SyntaxKind, text: &str) -> PreparsedSyntaxEvent<'_> {
        PreparsedSyntaxEvent::Token { kind, text }
    }
}
