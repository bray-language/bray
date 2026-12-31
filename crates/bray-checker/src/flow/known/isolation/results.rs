use bray_ir::MirOperand;
use bray_symbols::{BorrowKind, TypeData, TypeId};

use super::storage::{Isolations, WayBack};
use crate::ExecutionCondition;
use crate::flow::dataflow::BodyLocation;
use crate::flow::known::KnownFacts;
use crate::flow::known::find::BodyPremises;
use crate::flow::loans::{LoanId, Loans};
use crate::flow::writes::Inclusion;

impl BodyPremises<'_> {
    /// Returns which of the loans that a result holds reach elements that the body's declaration doesn't name. The `loans`
    /// tell which elements each borrow has.
    pub(in crate::flow) fn unnamed_elements(
        &self,
        known: &KnownFacts,
        loans: &Loans<'_>,
        location: BodyLocation,
        result: &MirOperand,
        held: impl Iterator<Item = LoanId>,
    ) -> Vec<LoanId> {
        let ty = self.unit.operand_type(result).expect("a result belongs to its body");
        let isolations = Isolations::new(self, None);

        let unnamed = held
            .filter(|loan| match loans.keeps_loan(*loan, ty) {
                None if let Some((borrowed, borrow, memory)) = loans.raw_borrow(*loan) => {
                    let at = BodyLocation::Operation(borrow);
                    let mut facts = self.at(known, at);

                    !isolations.keeps_raw_place(loans, borrowed.kind(), at, &memory.operands()[1], &mut |goal| {
                        self.prove(&mut facts, goal)
                    })
                }
                None | Some(Inclusion::Everything) => false,
                Some(Inclusion::Nothing) => true,
                Some(Inclusion::SomeElements) => {
                    let is_kept = |operation: &_| {
                        let at = BodyLocation::Operation(*operation);
                        let mut facts = self.at(known, at);

                        isolations.borrows_kept_elements(loans, *loan, at, &mut |goal| self.prove(&mut facts, goal))
                    };

                    !loans.taken_by(*loan).is_some_and(|operations| operations.iter().all(is_kept))
                }
            })
            .collect::<Vec<_>>();

        if unnamed.is_empty() {
            return unnamed;
        }

        // The value of the result can say more than the borrows that it came from.
        let mut facts = self.at(known, location);

        if isolations.leads_to_kept_elements(location, result, ty, &mut |goal| self.prove(&mut facts, goal)) {
            return Vec::new();
        }

        unnamed
    }
}

impl Isolations<'_, '_> {
    /// Whether what a loan borrows lies in the elements that the body's declaration lets a result keep.
    fn borrows_kept_elements(
        &self,
        loans: &Loans<'_>,
        loan: LoanId,
        at: BodyLocation,
        proves: &mut dyn FnMut(&ExecutionCondition) -> bool,
    ) -> bool {
        let borrowed = loans.loan(loan);
        let way = self.path_of(at, borrowed.place().projections(), loans.selected_by_call(loan));

        let mut place = WayBack::default().from(borrowed.place().storage());

        place.extend(&way);

        self.lies_in_any(&place, loans.kept_elements_of(loan), proves)
    }

    /// Whether what the body borrows through a raw pointer lies in the elements that its declaration lets a result keep.
    /// Trusted code vouches for a pointer when no term names where it comes from.
    fn keeps_raw_place(
        &self,
        loans: &Loans<'_>,
        kind: BorrowKind,
        at: BodyLocation,
        pointer: &MirOperand,
        proves: &mut dyn FnMut(&ExecutionCondition) -> bool,
    ) -> bool {
        self.raw_place(at, pointer, &[], proves).is_none_or(|place| {
            self.lies_in_any(&place, loans.kept_elements(place.storage, kind, place.depth()), proves)
        })
    }

    /// Whether a result that is a borrow leads to the elements that the body's declaration lets it keep.
    fn leads_to_kept_elements(
        &self,
        location: BodyLocation,
        result: &MirOperand,
        ty: TypeId,
        proves: &mut dyn FnMut(&ExecutionCondition) -> bool,
    ) -> bool {
        let TypeData::Borrow { kind, .. } = *self.premises.constants.type_data(ty) else {
            return false;
        };

        self.named_storage(result, &self.target_name(location, result))
            .is_some_and(|place| {
                self.lies_in_any(&place, self.loans().kept_elements(place.storage, kind, place.depth()), proves)
            })
    }
}
