//! Whether the raw memory that a body changes is in its write set.

use bray_ir::{MirOperand, MirOperationId, MirOperationKind, MirStorage, MirStorageKind};

use super::memory::MemoryOrigins;
use super::origins::{Origin, Origins};
use crate::flow::dataflow::BodyLocation;
use crate::flow::writes::{Inclusion, WriteSet, changed_operands};

impl MemoryOrigins<'_, '_> {
    /// Whether the raw memory that an operation changes belongs to the body or to what a write set has.
    pub(super) fn stays_within(&self, permitted: &WriteSet, id: MirOperationId) -> bool {
        let kind = self.premises.operation(id).kind();

        let changed = self.premises.terms.at(BodyLocation::Operation(id), |terms| -> Origins {
            match kind {
                // The loans tell what an operation changes through a borrow.
                MirOperationKind::Memory(memory) => changed_operands(memory)
                    .filter(|(_, ty)| self.borrow_kind(*ty).is_none())
                    .flat_map(|(operand, _)| self.of_operand(operand, terms))
                    .collect(),
                _ => self.given.get(&id).cloned().unwrap_or_default(),
            }
        });

        self.are_within(permitted, &changed)
    }

    /// Whether the memory that a memory operation reaches through a pointer belongs to the body or to what a write set has.
    /// `stays_within` tells that of the memory that a call gets.
    pub(super) fn leads_within(&self, permitted: &WriteSet, at: BodyLocation, pointer: &MirOperand) -> bool {
        let is_memory_operation = matches!(at, BodyLocation::Operation(id)
            if matches!(self.premises.operation(id).kind(), MirOperationKind::Memory(_)));

        let addressed = || self.premises.terms.at(at, |terms| self.of_operand(pointer, terms));

        !is_memory_operation || self.are_within(permitted, &addressed())
    }

    fn are_within(&self, permitted: &WriteSet, changed: &Origins) -> bool {
        changed.iter().all(|origin| match origin {
            Origin::Allocation(_) | Origin::Storage(_) => true,
            Origin::Reached(path) => {
                let place = self.premises.facts.move_paths().place(self.premises.unit.unit(), *path);

                match self.premises.unit.storage(place.storage()).map(MirStorage::kind) {
                    Some(MirStorageKind::Parameter(position) | MirStorageKind::BorrowedParameter(position)) => {
                        permitted.includes(*position)
                    }
                    Some(kind) => kind.static_reference().is_some_and(|reference| {
                        permitted.includes_static(reference, place.projections()) != Inclusion::Nothing
                    }),
                    None => false,
                }
            }
            Origin::Given(_) | Origin::Outside => permitted.includes_external(),
            Origin::Anywhere => false,
        })
    }
}
