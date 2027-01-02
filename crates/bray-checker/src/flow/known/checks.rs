use std::borrow::Cow;
use std::collections::BTreeMap;

use bray_ir::{MirBlockId, MirTerminatorKind};
use bray_symbols::SemanticValueStoreError;

use super::find::{BodyPremises, KnownFacts};
use super::merges::KeptFacts;
use crate::ExecutionCondition;
use crate::flow::dataflow::BodyLocation;

impl BodyPremises<'_> {
    /// Decides the asserted checks of the body, from what is known about the body when something else needed that
    /// already. A check that those facts don't decide may follow from what a loop keeps, which only `with_loops` asks.
    pub(in crate::flow) fn decided_checks(
        &self,
        known: Option<&KnownFacts>,
        with_loops: bool,
    ) -> Result<BTreeMap<MirBlockId, bool>, SemanticValueStoreError> {
        let mut decided = BTreeMap::new();

        // Nothing holds in a block that control never reaches.
        let checks = self
            .unit
            .asserted_checks()
            .iter()
            .copied()
            .filter(|check| self.facts.position(*check).is_some())
            .collect::<Vec<_>>();

        if checks.is_empty() {
            return Ok(decided);
        }

        // Only what is known in the blocks that lead to a check matters to it.
        let leading = self.facts.leading_to(checks.iter().copied());

        self.terms.solve_blocks(&leading);

        let mut open = checks
            .into_iter()
            .map(|check| (check, self.checked_condition(check)))
            .collect::<Vec<_>>();

        let known = match known {
            Some(known) => Cow::Borrowed(known),
            None => Cow::Owned(self.find_keeping(&leading, &KeptFacts::new(), None, None)?),
        };

        let mut remaining = |open: &mut Vec<_>, known: &KnownFacts| {
            open.retain(|(check, condition): &(MirBlockId, ExecutionCondition)| {
                let mut facts = self.at(known, BodyLocation::Terminator(*check));

                let Some(holds) = self.decide(&mut facts, condition) else {
                    return true;
                };

                decided.insert(*check, holds);

                false
            });

            open.iter()
                .map(|(_, condition)| condition.clone())
                .filter(|condition| !condition.contains_unknown())
                .collect::<Vec<_>>()
        };

        let goals = remaining(&mut open, &known);

        if with_loops && !goals.is_empty() && self.facts.order().iter().any(|block| self.starts_loop(*block)) {
            let blocks = self.facts.leading_to(open.iter().map(|(check, _)| *check));

            let wanted = open
                .iter()
                .map(|(check, condition)| (BodyLocation::Terminator(*check), condition))
                .collect::<Vec<_>>();

            let known = self.find_with_merges(&blocks, known.into_owned(), &goals, true, Some(&wanted))?;

            remaining(&mut open, &known);
        }

        Ok(decided)
    }

    fn checked_condition(&self, check: MirBlockId) -> ExecutionCondition {
        let MirTerminatorKind::Branch { condition, .. } = self.block(check).terminator().kind() else {
            panic!("the asserted check of {check:?} is a branch");
        };

        self.terms.operand_at(BodyLocation::Terminator(check), condition)
    }
}
