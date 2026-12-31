use hashbrown::HashSet;

use super::super::dense::DenseSet;
use super::model::{Holder, LoanId};
use super::places::Loans;
use super::state::LoanState;

impl LoanState {
    /// Adds the loans that some live value may hold, and those stored outside the body.
    pub(in crate::flow) fn add_active_loans(
        &self,
        loans: &Loans<'_>,
        is_live: impl Fn(Holder) -> bool,
        into: &mut DenseSet<LoanId>,
    ) {
        for (row, _) in loans.rows.holders().filter(|(_, holder)| is_live(*holder)) {
            self.add_all_in_row(loans, row, into);
        }

        self.stored_outside.iter().for_each(|loan| into.insert(loan));
    }

    /// Returns the loans that are active while the body still uses what `is_live` accepts.
    ///
    /// Those are the loans that live storage or a live value may hold. A storage that holds one is in use as long as the
    /// storage is borrowed, so what a storage borrowed by an active loan may hold counts too.
    pub(in crate::flow) fn active_loans(
        &self,
        loans: &Loans<'_>,
        is_live: impl Fn(Holder) -> bool,
    ) -> DenseSet<LoanId> {
        let mut active = DenseSet::empty(loans.len());

        for (row, _) in loans.rows.holders().filter(|(_, holder)| is_live(*holder)) {
            self.add_all_in_row(loans, row, &mut active);
        }

        let mut pending = active.iter().collect::<Vec<_>>();
        let mut seen = HashSet::new();

        while let Some(loan) = pending.pop() {
            let loan = loans.loan(loan);

            if !loan.is_made_by_body() || !loan.carries_borrows() || !seen.insert(loan.place().storage()) {
                continue;
            }

            let mut held = DenseSet::empty(loans.len());

            for row in loans
                .rows
                .storage(loan.place().storage())
                .into_iter()
                .flat_map(|row| loans.rows.with_parts(row))
            {
                self.add_all_in_row(loans, row, &mut held);
            }

            pending.extend(held.iter().filter(|loan| !active.contains(*loan)));
            active.union_with(&held);
        }

        active
    }

    /// Returns whether some storage or value of the body may hold a loan.
    pub(in crate::flow) fn is_held(&self, loans: &Loans<'_>, loan: LoanId) -> bool {
        loans.rows.holders().any(|(row, _)| {
            self.own.contains(row, loan) || loans.rows.inside(row).is_some_and(|row| self.inside.contains(row, loan))
        })
    }

    /// Adds the loans that the value in a row may hold and those that its references lead to.
    fn add_all_in_row(&self, loans: &Loans<'_>, row: usize, into: &mut DenseSet<LoanId>) {
        self.own.add_row_to(row, into);

        if let Some(row) = loans.rows.inside(row) {
            self.inside.add_row_to(row, into);
        }
    }
}
