use std::cell::Cell;
use std::collections::BTreeMap;

use crate::{MirBlockId, MirOperand, MirOperationKind, MirPlace, MirStorageId, MirTerminatorKind, MirValueId};

use super::local_id_remap::{MirLocalIdMapping, remap_operand_ids, remap_operation, remap_terminator};

struct Substitution<'a> {
    values: Option<&'a BTreeMap<MirValueId, MirOperand>>,
    places: Option<&'a BTreeMap<MirStorageId, MirPlace>>,
}

impl MirLocalIdMapping for Substitution<'_> {
    fn block(&self, old: MirBlockId) -> MirBlockId {
        old
    }

    fn storage(&self, old: MirStorageId) -> MirStorageId {
        old
    }

    fn value(&self, old: MirValueId) -> MirValueId {
        old
    }

    fn storage_place(&self, old: MirStorageId) -> Option<&MirPlace> {
        self.places.and_then(|places| places.get(&old))
    }

    fn remap_operand(&self, operand: &mut MirOperand) {
        if let MirOperand::Value(value) = operand
            && let Some(replacement) = self.values.and_then(|values| values.get(value))
        {
            // Each instruction owns its operand while paths retain shared immutable storage.
            *operand = replacement.clone();
        } else {
            remap_operand_ids(operand, self);
        }
    }
}

/// Turns the last copy of each place that an operation makes into a move.
struct MovedCopies<'a> {
    places: &'a [MirPlace],
    /// How many copies of each place are still to come.
    remaining: Vec<Cell<usize>>,
}

impl MirLocalIdMapping for MovedCopies<'_> {
    fn block(&self, old: MirBlockId) -> MirBlockId {
        old
    }

    fn storage(&self, old: MirStorageId) -> MirStorageId {
        old
    }

    fn value(&self, old: MirValueId) -> MirValueId {
        old
    }

    fn remap_operand(&self, operand: &mut MirOperand) {
        let MirOperand::Copy(place) = operand else {
            return;
        };

        let Some(index) = self.places.iter().position(|moved| moved == place) else {
            return;
        };

        let remaining = self.remaining[index].get() - 1;

        self.remaining[index].set(remaining);

        if remaining == 0 {
            // The mapping sees the operand by reference, so the place can't leave it.
            *operand = MirOperand::Move(place.clone());
        }
    }
}

impl MirOperationKind {
    /// Makes the last copy of each of these places take the value itself.
    pub(super) fn move_last_copies(&mut self, places: &[MirPlace]) {
        let remaining = places
            .iter()
            .map(|place| {
                let mut copies = 0;

                self.for_each_operand(|operand| {
                    copies += usize::from(matches!(operand, MirOperand::Copy(copied) if copied == place));
                });

                assert!(copies > 0, "the operation copies {place:?}: {self:?}");

                Cell::new(copies)
            })
            .collect();

        remap_operation(self, &MovedCopies { places, remaining });
    }
}

impl MirOperand {
    /// Replaces computed values, including selectors, with established equal operands.
    /// Replacements must preserve type and ownership and be available at the use.
    pub fn substitute_values(&mut self, replacements: &BTreeMap<MirValueId, MirOperand>) {
        Substitution { values: Some(replacements), places: None }.remap_operand(self);
    }
}

impl MirOperationKind {
    /// Replaces storage roots with existing places while preserving their projections.
    /// The caller must preserve type, initialization, authority and lifetime at every use.
    pub fn substitute_places(&mut self, replacements: &BTreeMap<MirStorageId, MirPlace>) {
        remap_operation(self, &Substitution { values: None, places: Some(replacements) });
    }

    /// Replaces computed inputs, including projection selectors, with established equal operands.
    /// Replacements must dominate their uses and preserve the original value's type and ownership.
    pub fn substitute_values(&mut self, replacements: &BTreeMap<MirValueId, MirOperand>) {
        remap_operation(self, &Substitution { values: Some(replacements), places: None });
    }
}

impl MirTerminatorKind {
    /// Replaces storage roots with existing places, including edge and projection operands.
    /// The caller must preserve the source place's checked ownership and lifetime.
    pub fn substitute_places(&mut self, replacements: &BTreeMap<MirStorageId, MirPlace>) {
        remap_terminator(self, &Substitution { values: None, places: Some(replacements) });
    }

    /// Replaces computed inputs and edge arguments with established equal operands.
    /// Replacements must dominate their uses and preserve the original value's type and ownership.
    pub fn substitute_values(&mut self, replacements: &BTreeMap<MirValueId, MirOperand>) {
        remap_terminator(self, &Substitution { values: Some(replacements), places: None });
    }
}
