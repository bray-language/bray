use bray_ir::{
    MirBlockId, MirOperand, MirPatternPredicate, MirPlace, MirProjection, MirProjectionKind, MirStorageId,
    MirStorageKind, MirTerminatorKind,
};
use bray_symbols::{BorrowKind, TypeData};
use hashbrown::HashMap;

use super::accesses::BodyOwnership;
use super::terms::blocks_of_single_writes;

/// The tests that control passes on the way to a place, for places that stay the same after the test.
pub(super) struct PassedTests<'find, 'body> {
    ownership: &'find BodyOwnership<'body>,
    /// The storages that get a value in only one place of the body. Between a test on every way to an access and that
    /// access, nothing gives them another one: control would have to get to that place without the test, and then also to
    /// the access.
    written_once: HashMap<MirStorageId, MirBlockId>,
}

impl<'find, 'body> PassedTests<'find, 'body> {
    pub(super) fn new(ownership: &'find BodyOwnership<'body>) -> Self {
        Self {
            ownership,
            written_once: blocks_of_single_writes(ownership.unit, ownership.facts),
        }
    }

    /// Whether every way to a block passes a test that shows that `place` matches `pattern` there.
    pub(super) fn show(&self, block: MirBlockId, place: &MirPlace, pattern: MirPatternPredicate) -> bool {
        let BodyOwnership { unit, facts, .. } = self.ownership;

        if !self.stays_the_same(place) {
            return false;
        }

        let mut block = block;

        while let Some(before) = facts.immediate_dominator(block) {
            let terminator = unit.block(before).expect("an ordered block belongs to its body").terminator();

            if let MirTerminatorKind::PatternBranch { subject, predicate, matched, unmatched } = terminator.kind()
                && facts.entry_count(block) == 1
                && let MirOperand::Copy(subject) | MirOperand::Move(subject) = subject
                && (*predicate == pattern && matched.target() == block
                    || is_opposite(*predicate, pattern) && unmatched.target() == block)
                && facts.move_paths().named(subject.storage(), subject.projections())
                    == facts.move_paths().named(place.storage(), place.projections())
            {
                return true;
            }

            block = before;
        }

        false
    }

    /// Whether a place holds the same value for as long as its storage holds one.
    fn stays_the_same(&self, place: &MirPlace) -> bool {
        let storage = self
            .ownership
            .unit
            .storage(place.storage())
            .expect("a place belongs to its body");

        self.written_once.contains_key(&place.storage())
            && matches!(
                storage.kind(),
                MirStorageKind::Local | MirStorageKind::Temporary | MirStorageKind::Parameter(_)
            )
            && place.projections().iter().all(|projection| self.keeps(projection))
    }

    /// Whether a projection of a value that stays the same leads to a place that does so too. Nobody replaces what a shared
    /// borrow leads to while the borrow is in use, unless its type lets other code do so.
    fn keeps(&self, projection: &MirProjection) -> bool {
        let loans = &self.ownership.loans.loans;

        match projection.kind() {
            MirProjectionKind::Dereference => matches!(
                loans.values().type_data(projection.source_type()),
                TypeData::Borrow { kind: BorrowKind::Shared, target } if !(loans.rules.changes_shared)(*target)
            ),
            MirProjectionKind::Field(_)
            | MirProjectionKind::TupleField(_)
            | MirProjectionKind::ElementFromStart(_)
            | MirProjectionKind::ElementFromEnd(_)
            | MirProjectionKind::ActiveUnionPayloadField { .. }
            | MirProjectionKind::ActiveUnionPayloadElement { .. }
            | MirProjectionKind::NullableValue => true,
            MirProjectionKind::Index(_)
            | MirProjectionKind::Slice { .. }
            | MirProjectionKind::Variant(_)
            | MirProjectionKind::OwnedStorage
            | MirProjectionKind::OwnedTarget => false,
        }
    }
}

/// Whether a value that doesn't match one of two patterns matches the other one.
const fn is_opposite(left: MirPatternPredicate, right: MirPatternPredicate) -> bool {
    matches!(
        (left, right),
        (MirPatternPredicate::NullableAbsent, MirPatternPredicate::NullablePresent)
            | (MirPatternPredicate::NullablePresent, MirPatternPredicate::NullableAbsent)
    )
}
