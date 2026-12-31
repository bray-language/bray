use bray_source::TextSize;

use crate::green::{GreenElement, GreenNode, hidden_token};
use crate::layout::is_body;
use crate::node::GreenSyntaxNode;
use crate::{SourceSyntaxNode, SourceUnitSyntax, SyntaxKind};

impl SourceUnitSyntax {
    /// Returns this source unit with the content of every body hidden.
    ///
    /// Each body keeps its kind and its extent. Every node outside a body has the same anchor in
    /// both trees.
    pub fn surface(&self) -> Self {
        Self::from_green(
            // Source snapshots share their immutable text.
            self.source().clone(),
            hide_bodies(self.green_node()),
            TextSize::ZERO,
        )
    }

    /// Returns whether the source unit contains missing tokens or skipped syntax, also in its bodies.
    pub fn has_syntax_errors(&self) -> bool {
        let mut pending = vec![self.green_node()];

        while let Some(node) = pending.pop() {
            if node.kind() == SyntaxKind::SkippedSyntax {
                return true;
            }

            for child in node.children() {
                match child {
                    GreenElement::Token(token) if token.presence().is_missing() => return true,
                    GreenElement::Token(_) => {}
                    GreenElement::Node(node) => pending.push(node),
                }
            }
        }

        false
    }
}

/// A node on the way to the bodies below it.
struct Parent<'green> {
    node: &'green GreenNode,
    next: usize,
    /// The children before `next`, set as soon as one of them differs from the original.
    changed: Option<Vec<GreenElement>>,
}

impl<'green> Parent<'green> {
    const fn new(node: &'green GreenNode) -> Self {
        Self { node, next: 0, changed: None }
    }

    /// Moves behind the next child, which `replacement` replaces.
    fn finish_child(&mut self, replacement: Option<GreenNode>) {
        let children = self.node.children();

        if let Some(replacement) = replacement {
            self.changed
                .get_or_insert_with(|| children[..self.next].to_vec())
                .push(GreenElement::Node(replacement));
        } else if let Some(changed) = &mut self.changed {
            // Unchanged children share their immutable subtrees.
            changed.push(children[self.next].clone());
        }

        self.next += 1;
    }
}

fn hide_bodies(root: &GreenNode) -> GreenNode {
    let mut parents = vec![Parent::new(root)];

    loop {
        let parent = parents.last_mut().expect("the root ends the walk");

        match parent.node.children().get(parent.next) {
            Some(GreenElement::Token(_)) => parent.finish_child(None),
            // A block in a signature belongs to the surface with all that it declares.
            Some(GreenElement::Node(child)) if child.kind() == SyntaxKind::BlockItem => parent.finish_child(None),
            Some(GreenElement::Node(child)) if is_body(parent.node.kind(), child) => {
                parent.finish_child(Some(hidden_body(child)));
            }
            Some(GreenElement::Node(child)) => parents.push(Parent::new(child)),
            None => {
                let finished = parents.pop().expect("the current node is on the stack");

                let changed = finished.changed.map(|children| GreenNode::new(finished.node.kind(), children));

                let Some(parent) = parents.last_mut() else {
                    // A source unit without bodies is its own surface.
                    return changed.unwrap_or_else(|| root.clone());
                };

                parent.finish_child(changed);
            }
        }
    }
}

fn hidden_body(body: &GreenNode) -> GreenNode {
    GreenNode::new(body.kind(), hidden_token(body.children()))
}
