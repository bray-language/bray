use std::cell::RefCell;
use std::ops::{Deref, DerefMut};
use std::rc::Rc;

use bray_ir::MirBlockId;

use super::find::{BodyPremises, KnownFacts};
use crate::execution_guarantees::Facts;
use crate::flow::facts::block_index;

/// Tells the facts that one pass finds from those of other passes. Copies of them can change, so each copy counts as
/// found by another pass.
#[derive(Default)]
pub(super) struct Pass(Rc<()>);

impl Clone for Pass {
    fn clone(&self) -> Self {
        Self::default()
    }
}

/// The facts that proofs collected for earlier points of a body, which the next ones go on with.
///
/// Most of what holds at one point also holds at the next one. So a proof only removes and adds what the blocks say that
/// don't lead to both of them, instead of collecting everything from the start of the body.
#[derive(Default)]
pub(in crate::flow) struct EarlierPoints(RefCell<Vec<Collected>>);

struct Collected {
    facts: Facts,
    /// The pass that found the facts. Keeping it here means that no other pass gets the same address.
    pass: Rc<()>,
    /// The blocks that lead to the point in the dominator tree, each with a mark of what holds where it starts.
    path: Vec<(MirBlockId, usize)>,
}

impl Default for Collected {
    fn default() -> Self {
        Self {
            facts: Facts::new([]),
            pass: Rc::default(),
            path: Vec::new(),
        }
    }
}

/// What holds at a point of a body, and what a proof adds to it.
pub(in crate::flow) struct PointFacts<'points> {
    earlier: &'points EarlierPoints,
    collected: Collected,
}

impl BodyPremises<'_> {
    /// Returns what holds when a block starts.
    pub(super) fn at_start(&self, known: &KnownFacts, block: MirBlockId) -> PointFacts<'_> {
        let mut collected = self.earlier.0.borrow_mut().pop().unwrap_or_default();

        if !Rc::ptr_eq(&collected.pass, &known.pass.0) {
            collected.pass = Rc::clone(&known.pass.0);
            collected.path.clear();
        }

        let mut added = vec![block];
        let mut last = Some(block);

        // Dominators come first in the order of the blocks.
        let order = |block: MirBlockId| (self.facts.position(block), block_index(block));

        let shared = loop {
            let Some(block) = last else {
                break 0;
            };

            if let Ok(shared) = collected.path.binary_search_by_key(&order(block), |(other, _)| order(*other)) {
                break shared + 1;
            }

            last = self.facts.immediate_dominator(block);
            added.extend(last);
        };

        collected.path.truncate(shared);

        let Collected { facts, path, .. } = &mut collected;

        facts.undo(path.last().map_or(0, |(_, start)| *start));

        for block in added.into_iter().rev().skip(usize::from(shared > 0)) {
            if let Some((before, _)) = path.last() {
                self.visit_passed_facts(&known.blocks, *before, block, &mut |fact| self.add(facts, fact));
            }

            for fact in &known.blocks[block_index(block)].start {
                self.add(facts, fact);
            }

            path.push((block, facts.mark()));
        }

        PointFacts { earlier: &self.earlier, collected }
    }
}

impl Deref for PointFacts<'_> {
    type Target = Facts;

    fn deref(&self) -> &Facts {
        &self.collected.facts
    }
}

impl DerefMut for PointFacts<'_> {
    fn deref_mut(&mut self) -> &mut Facts {
        &mut self.collected.facts
    }
}

impl Drop for PointFacts<'_> {
    fn drop(&mut self) {
        self.earlier.0.borrow_mut().push(std::mem::take(&mut self.collected));
    }
}
