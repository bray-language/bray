//! The borrows of raw places that a body makes.

use bray_bound_tree::CheckedMemoryOperationKind;
use bray_ir::{MirMemoryOperation, MirOperand, MirOperationId, MirOperationKind, MirPlace, MirUnit, MirValueId};
use bray_symbols::TypeData;
use hashbrown::HashMap;

use super::super::dense::DenseSet;
use super::model::{Loan, LoanId, LoanOrigin};
use super::places::Loans;

impl Loans<'_> {
    /// Returns these loans for an analysis in which borrows of raw places leave out what their pointers depend on, or
    /// nothing when the body makes no such borrow.
    pub(in crate::flow) fn without_raw_pointers(&self) -> Option<Self> {
        (!self.raw_borrows.is_empty()).then(|| {
            let mut loans = self.clone();

            loans.leaves_out_pointers = true;

            loans
        })
    }

    /// Whether a loan is the borrow of a pointer that a borrow of a raw place holds.
    pub(super) fn borrows_raw_place(&self, loan: LoanId) -> bool {
        self.raw_borrows.contains_key(&loan)
    }

    /// Leaves only the borrows of pointers in a set that borrows of raw places hold.
    pub(super) fn keep_raw_borrows(&self, loans: &mut DenseSet<LoanId>) {
        for loan in loans.iter().filter(|loan| !self.borrows_raw_place(*loan)).collect::<Vec<_>>() {
            loans.remove(loan);
        }
    }

    /// Returns the borrow of a raw place that a loan belongs to, as a loan of that place.
    pub(in crate::flow) fn raw_borrow(&self, loan: LoanId) -> Option<(Loan, MirOperationId, &MirMemoryOperation)> {
        let id = *self.raw_borrows.get(&loan)?;

        let MirOperationKind::Memory(memory) = self
            .unit
            .operation(id)
            .expect("a borrow of a raw place belongs to its body")
            .kind()
        else {
            panic!("a memory operation borrows a raw place: {id:?}");
        };

        let target = |ty| match self.values.type_data(ty) {
            TypeData::Borrow { kind, target } => (*kind, *target),
            data => panic!("a borrow of a raw place results in a borrow, not in {data:?}"),
        };

        let (kind, ty) = target(memory.result_type().expect("a borrow of a raw place has a result"));

        let place = self.loan(loan).place();

        Some((
            Loan {
                origin: LoanOrigin::Borrow(id),
                place: MirPlace::new(place.storage(), place.projections().iter().cloned(), ty),
                kind,
                carries_borrows: self.carries_borrows(ty),
                takes_named: (self.rules.names_borrows)(ty),
            },
            id,
            memory,
        ))
    }

    /// Returns whether borrows of raw places leave out what their pointers depend on.
    pub(super) const fn leaves_out_pointers(&self) -> bool {
        self.leaves_out_pointers
    }

    /// Returns whether a loan belongs to a borrow of a raw place that leaves out what its pointer depends on.
    pub(super) fn leaves_out_pointer(&self, loan: LoanId) -> bool {
        self.leaves_out_pointers && self.borrows_raw_place(loan)
    }
}

/// Returns the borrows of pointers that borrows of raw places hold, with the operation that borrows the raw place.
pub(super) fn raw_borrows(unit: &MirUnit, created: &HashMap<MirValueId, LoanId>) -> HashMap<LoanId, MirOperationId> {
    let mut borrows = HashMap::new();

    for (id, operation) in unit.operations_with_ids() {
        if let MirOperationKind::Memory(memory) = operation.kind()
            && matches!(
                memory.kind(),
                CheckedMemoryOperationKind::BorrowFrom { .. } | CheckedMemoryOperationKind::BorrowRangeFrom { .. }
            )
            && let Some(MirOperand::Value(owner)) = memory.operands().first()
            && let Some(loan) = created.get(owner)
        {
            borrows.insert(*loan, id);
        }
    }

    borrows
}
