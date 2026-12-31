use std::collections::BTreeSet;
use std::slice;

use bray_source::{SourceRegions, TextSize};

use crate::green::{GreenElement, GreenNode};
use crate::layout::holds_declarations;
use crate::node::GreenSyntaxNode;
use crate::token::GreenToken;
use crate::{SourceSyntaxNode, SourceUnitSyntax, SyntaxKind};

/// The regions of a source that an edit changes.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ChangedRegions {
    /// The parts of the surface with other content. A body that is new or gone also changes the surface around it.
    surface: BTreeSet<u32>,
    bodies: BTreeSet<u32>,
}

impl ChangedRegions {
    /// Adds a region that must count as changed.
    pub fn insert(&mut self, region: u32) {
        if SourceRegions::is_body(region) {
            self.bodies.insert(region);
        } else {
            self.surface.insert(region);
        }
    }

    /// Returns whether everything outside of the bodies is the same as before.
    pub fn keeps_surface(&self) -> bool {
        self.surface.is_empty()
    }

    /// Returns whether the surface between two regions, including these, is the same as before.
    pub fn keeps_surface_between(&self, first: u32, last: u32) -> bool {
        self.surface.range(first..=last).next().is_none()
    }

    /// Returns whether a body is still there and has the same content.
    pub fn keeps_body(&self, region: u32) -> bool {
        !self.bodies.contains(&region)
    }
}

impl SourceUnitSyntax {
    /// Returns the regions that differ from the ones in `previous`, which this unit continues.
    ///
    /// Trivia between declarations does not count. Trivia inside a signature or a body counts, because a message can
    /// quote it. So whatever a reader takes from an unchanged region is the same in both.
    pub fn changed_regions(&self, previous: &Self) -> ChangedRegions {
        let (previous, current) = (RegionContents::of(previous), RegionContents::of(self));
        let (mut left, mut right) = (previous.iter().peekable(), current.iter().peekable());
        let mut changed = ChangedRegions::default();

        while let Some(number) = [left.peek(), right.peek()].into_iter().flatten().map(|(number, _)| *number).min() {
            let left = left.next_if(|(candidate, _)| *candidate == number);
            let right = right.next_if(|(candidate, _)| *candidate == number);

            if left == right {
                continue;
            }

            changed.insert(number);

            if left.is_none() || right.is_none() {
                changed.surface.insert(number);
            }
        }

        changed
    }
}

/// The nodes and tokens of a source unit by region.
#[derive(Default)]
struct RegionContents<'syntax> {
    contents: Vec<Content<'syntax>>,
    /// The number of each region with the end of its contents.
    regions: Vec<(u32, usize)>,
}

#[derive(Debug, Eq, PartialEq)]
enum Content<'syntax> {
    Node(SyntaxKind),
    Token {
        kind: SyntaxKind,
        is_missing: bool,
        /// An end of file without trivia has no extent, so nodes do not reach up to it.
        is_empty: bool,
        text: &'syntax str,
        /// The trivia after the last token and before this one.
        trivia: Option<(&'syntax str, &'syntax str)>,
    },
    End,
}

impl<'syntax> RegionContents<'syntax> {
    fn of(source_unit: &'syntax SourceUnitSyntax) -> Self {
        let regions = source_unit.source().layout().regions();
        let mut regions = regions.numbers().zip(regions.token_ends());
        let mut current = regions.next();

        let mut result = Self::default();
        let mut open = vec![open_node(source_unit.green_node())];
        let mut last_token = None::<&GreenToken>;
        let mut token_index = 0;

        // The nodes around both the last token and the next one, and where the nodes that end at the last one stop.
        let mut shared_depth = 1;
        let mut ended = 0;

        while let Some((_, children)) = open.last_mut() {
            match children.next() {
                Some(GreenElement::Node(node)) => {
                    open.push(open_node(node));
                    result.contents.push(Content::Node(node.kind()));
                }
                Some(GreenElement::Token(token)) => {
                    let (number, _) = current.expect("every token has a region");
                    let mut number = number;
                    let starts_region = current.is_some_and(|(_, end)| token_index == end);

                    if starts_region {
                        result.regions.push((number, ended));
                        current = regions.next();
                        (number, _) = current.expect("every token has a region");
                    }

                    let trivia_counts = !starts_region
                        && (SourceRegions::is_body(number) || !holds_declarations(open[shared_depth - 1].0));

                    result.contents.push(Content::Token {
                        kind: token.kind(),
                        is_missing: token.presence().is_missing(),
                        is_empty: token.full_width() == TextSize::ZERO,
                        text: token.text(),
                        trivia: last_token
                            .filter(|_| trivia_counts)
                            .map(|last| (last.trailing_trivia().text(), token.leading_trivia().text())),
                    });

                    last_token = Some(token);
                    token_index += 1;
                    shared_depth = open.len();
                    ended = result.contents.len();
                }
                None => {
                    open.pop();
                    result.contents.push(Content::End);

                    // An empty node ends too, but it belongs to what follows if the nodes around it stay open.
                    if open.len() < shared_depth {
                        shared_depth = open.len();
                        ended = result.contents.len();
                    }
                }
            }
        }

        if let Some((number, _)) = current {
            result.regions.push((number, result.contents.len()));
        }

        result
    }

    /// Returns the contents of each region in source order.
    fn iter(&self) -> impl Iterator<Item = (u32, &[Content<'syntax>])> {
        let starts = std::iter::once(0).chain(self.regions.iter().map(|(_, end)| *end));

        self.regions
            .iter()
            .zip(starts)
            .map(|((number, end), start)| (*number, &self.contents[start..*end]))
    }
}

fn open_node(node: &GreenNode) -> (SyntaxKind, slice::Iter<'_, GreenElement>) {
    (node.kind(), node.children().iter())
}
