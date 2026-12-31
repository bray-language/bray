use std::collections::HashMap;
use std::hash::{Hash, Hasher};

use bray_base::ContentHasher;
use bray_source::{RegionKey, SourceLayout, SourceLayoutBuilder, SourceRegions, TextSize};

use crate::green::{GreenElement, GreenNode, checked_add};
use crate::kind::SyntaxKind;
use crate::token::GreenToken;

/// Returns the stable position table for the syntax of a whole source, which continues the regions of `previous`.
///
/// Every declaration of a module or a type has regions of its own, so its positions do not depend on the declarations
/// beside it. The block of a callable and the defining expression of a constant, a static or a predicate are bodies.
/// The closing brace of a block belongs to the surface, so the end of the block stays in place when its content changes.
/// An expression in a signature belongs to the surface with all that it declares.
pub(crate) fn source_layout(root: &GreenNode, previous: Option<&SourceRegions>) -> SourceLayout {
    let mut builder = SourceLayoutBuilder::default();
    let mut offset = TextSize::ZERO;
    let mut pending = vec![(root, 0)];
    let mut body = None::<Body>;
    let mut declarations = Declarations::new();

    // Only a token starts a region, so no region is empty.
    let mut starts_region = true;

    while let Some((parent, index)) = pending.pop() {
        if body
            .as_ref()
            .is_some_and(|body| pending.len() < body.outer_depth || body.is_closed_by(parent, index, pending.len()))
        {
            starts_region = true;
            body = None;
        }

        starts_region |= declarations.leave(pending.len());

        let Some(child) = parent.children().get(index) else {
            continue;
        };

        pending.push((parent, index + 1));

        match child {
            GreenElement::Token(token) => {
                if std::mem::take(&mut starts_region) {
                    builder.start_region(declarations.next_region(body.is_some()));
                }

                let full_end = checked_add(offset, token.full_width(), "layout token end");

                builder.push_token(token.range(offset), full_end);
                offset = full_end;
            }
            GreenElement::Node(node) => {
                let is_in_block = || pending.iter().any(|(outer, _)| outer.kind() == SyntaxKind::BlockItem);

                if body.is_none() && holds_declarations(parent.kind()) && !is_in_block() {
                    declarations.enter(node, pending.len());
                    starts_region = true;
                }

                if body.is_none() && is_body(parent.kind(), node) && !is_in_block() {
                    starts_region = true;
                    body = Some(Body { kind: node.kind(), outer_depth: pending.len() });
                }

                pending.push((node, 0));
            }
        }
    }

    builder.build(previous)
}

/// The declarations around the current place of the walk, from the source unit inwards.
struct Declarations {
    open: Vec<OpenDeclaration>,
    /// How many declarations with the same container, kind and name came before.
    repeated: HashMap<u64, u32>,
}

struct OpenDeclaration {
    /// The number of nodes around the declaration.
    outer_depth: usize,
    /// Names the declaration by its container, its kind and its name.
    key: u64,
    regions: u32,
}

impl Declarations {
    fn new() -> Self {
        Self {
            open: vec![OpenDeclaration { outer_depth: 0, key: 0, regions: 0 }],
            repeated: HashMap::new(),
        }
    }

    fn enter(&mut self, declaration: &GreenNode, outer_depth: usize) {
        let mut hasher = ContentHasher::default();

        self.current().key.hash(&mut hasher);
        declaration.kind().hash(&mut hasher);
        hash_name(declaration, &mut hasher);

        let name = hasher.finish();
        let repeated = self.repeated.entry(name).or_default();

        self.open.push(OpenDeclaration {
            outer_depth,
            key: hash_pair(name, *repeated),
            regions: 0,
        });

        *repeated += 1;
    }

    /// Leaves the declarations that end before a place with `depth` nodes around it. Returns whether there was one.
    fn leave(&mut self, depth: usize) -> bool {
        let count = self.open.len();

        // The source unit holds the rest of the walk.
        while self.open.len() > 1 && self.current().outer_depth > depth {
            self.open.pop();
        }

        self.open.len() < count
    }

    fn next_region(&mut self, is_body: bool) -> RegionKey {
        let declaration = self.current();
        let key = RegionKey::new(hash_pair(declaration.key, declaration.regions), is_body);

        declaration.regions += 1;

        key
    }

    fn current(&mut self) -> &mut OpenDeclaration {
        self.open.last_mut().expect("the source unit is always open")
    }
}

fn hash_pair(key: u64, count: u32) -> u64 {
    let mut hasher = ContentHasher::default();

    (key, count).hash(&mut hasher);

    hasher.finish()
}

/// Hashes the name of a declaration, or its text outside of bodies and other declarations if it has no name.
fn hash_name(declaration: &GreenNode, hasher: &mut ContentHasher) {
    if let Some(name) = declaration.children().iter().find_map(name_of) {
        name.text().hash(hasher);

        return;
    }

    let mut pending = vec![(declaration.kind(), declaration.children().iter())];

    while let Some((parent, children)) = pending.last_mut() {
        match children.next() {
            Some(GreenElement::Token(token)) => token.text().hash(hasher),
            Some(GreenElement::Node(node)) if holds_declarations(node.kind()) || is_body(*parent, node) => {}
            Some(GreenElement::Node(node)) => pending.push((node.kind(), node.children().iter())),
            None => {
                pending.pop();
            }
        }
    }
}

/// Returns the name that a child of a declaration gives it.
fn name_of(child: &GreenElement) -> Option<&GreenToken> {
    match child {
        GreenElement::Token(token) => (token.kind() == SyntaxKind::IdentifierToken).then_some(token),
        GreenElement::Node(node) if node.kind() == SyntaxKind::TypedIdentifier => {
            node.children().iter().find_map(name_of)
        }
        GreenElement::Node(_) => None,
    }
}

/// Returns whether a node holds whole declarations.
pub(crate) const fn holds_declarations(kind: SyntaxKind) -> bool {
    matches!(
        kind,
        SyntaxKind::SourceUnit
            | SyntaxKind::ModuleBody
            | SyntaxKind::StructBody
            | SyntaxKind::UnionBody
            | SyntaxKind::TraitBody
            | SyntaxKind::ImplementationBody
    )
}

/// The body that the walk is in.
struct Body {
    kind: SyntaxKind,
    /// The number of nodes around the body.
    outer_depth: usize,
}

impl Body {
    /// Returns whether the child at `index` is the brace that ends the block of a callable.
    fn is_closed_by(&self, parent: &GreenNode, index: usize, depth: usize) -> bool {
        self.kind == SyntaxKind::CallableBodyBlockExpression
            && depth == self.outer_depth + 1
            && index + 1 == parent.children().len()
            && matches!(&parent.children()[index], GreenElement::Token(token) if token.kind() == SyntaxKind::CloseBraceToken)
    }
}

/// Returns whether `node` below `parent` is a body, unless a block item contains it.
///
/// A body with no text before its closing brace has nothing to hide, so it belongs to the surface.
pub(crate) fn is_body(parent: SyntaxKind, node: &GreenNode) -> bool {
    let has_body_kind = match node.kind() {
        // A lambda outside a body is part of a signature.
        SyntaxKind::CallableBodyBlockExpression => parent != SyntaxKind::LambdaExpression,
        SyntaxKind::Expression => matches!(
            parent,
            SyntaxKind::ConstantDeclaration
                | SyntaxKind::StaticDeclaration
                | SyntaxKind::PredicateDeclaration
                | SyntaxKind::TraitConstantMemberDeclaration
                | SyntaxKind::TraitPredicateMemberDeclaration
        ),
        _ => false,
    };

    has_body_kind && has_hidden_text(node)
}

/// Returns whether a body has text before the brace that ends it.
fn has_hidden_text(body: &GreenNode) -> bool {
    let children = match body.children() {
        [GreenElement::Node(block)] if body.kind() == SyntaxKind::CallableBodyBlockExpression => block.children(),
        children => children,
    };

    children.iter().any(|child| {
        child.full_width() > TextSize::ZERO
            && !matches!(child, GreenElement::Token(token) if token.kind() == SyntaxKind::CloseBraceToken)
    })
}
