use std::collections::BTreeSet;

use bray_bound_tree::StorageProjection;
use bray_ir::{MirOperationId, MirPlace, MirStorageId, MirUnit, MirValueId};
use bray_symbols::{BorrowKind, SemanticValueStore};

use super::super::dataflow::{ForwardResults, solve_forward};
use super::super::dense::DenseIndex;
use super::super::facts::BodyFacts;
use super::super::initialization::{InitializationAnalysis, InitializationState};
use super::super::parts::typed_component;
use super::super::writes::WriteSet;
use super::analysis::LoanAnalysis;
use super::declared::BorrowRules;
use super::ends::EmptyEnds;
use super::places::Loans;
use super::state::{LoanState, is_behind_reference};

/// One loan of a body.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct LoanId(u32);

impl DenseIndex for LoanId {
    fn index(self) -> usize {
        usize::try_from(self.0).expect("loan ids fit in usize")
    }

    fn from_index(index: usize) -> Self {
        Self(u32::try_from(index).expect("a body has fewer than u32::MAX loans"))
    }
}

/// Where a loan comes from.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LoanOrigin {
    /// A borrow operation of the body.
    Borrow(MirOperationId),
    /// The borrow that a call lends to the body through the input at this position.
    Lent(u32),
    /// Any borrow that the input at this position already contained when the call began. For a raw pointer, only those
    /// stored where it points.
    Contents(u32),
    /// Any borrow that the raw pointer in the input at this position was made from.
    Pointer(u32),
    /// Any borrow that a part of a static holds. Nothing changes a static in place, so it always leads to what its
    /// initializer borrowed.
    Static,
    /// Any borrow in the result of an operation that leads to storage outside the program. The place is the storage that
    /// stands for the result's contents.
    Outside {
        /// Whether a declaration says that the result leads there. Otherwise a raw pointer does.
        is_named: bool,
    },
    /// The borrow of an earlier input that the default of the parameter with this storage may have made.
    Default(MirStorageId),
}

/// What one loan borrows and how.
#[derive(Clone, Debug)]
pub struct Loan {
    pub(super) origin: LoanOrigin,
    pub(super) place: MirPlace,
    pub(super) kind: BorrowKind,
    pub(super) carries_borrows: bool,
    pub(super) takes_named: bool,
}

impl Loan {
    /// Returns where the loan comes from.
    pub const fn origin(&self) -> LoanOrigin {
        self.origin
    }

    /// Returns whether the borrow is one of the body's own storage or one that the body makes itself, rather than one that
    /// came from outside the body.
    pub(in crate::flow) const fn is_made_by_body(&self) -> bool {
        matches!(self.origin, LoanOrigin::Borrow(_) | LoanOrigin::Default(_))
    }

    /// Returns whether the borrowed storage lies behind a reference in the storage of the loan's place. What an input or a
    /// static leads to always does.
    pub(in crate::flow) fn is_behind_reference(&self) -> bool {
        !self.is_made_by_body() || is_behind_reference(self.place.projections())
    }

    /// Returns the borrowed place. For a loan of an input, that is the storage of the input, and for one from outside the
    /// storage that stands for the result it came in with.
    pub const fn place(&self) -> &MirPlace {
        &self.place
    }

    /// Returns whether the loan shares or excludes access to its place.
    pub const fn kind(&self) -> BorrowKind {
        self.kind
    }

    /// Returns whether the borrowed place can contain borrows itself.
    pub(in crate::flow) const fn carries_borrows(&self) -> bool {
        self.carries_borrows
    }

    /// Returns whether the borrowed place can take in a borrow that the body itself can name.
    pub(super) const fn takes_named(&self) -> bool {
        self.takes_named
    }
}

/// A storage or value that can hold borrows.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::flow) enum Holder {
    Storage(MirStorageId),
    Value(MirValueId),
}

/// The loans of one body and what may hold each of them, at every point of the body.
pub struct BodyLoans<'body> {
    pub(in crate::flow) loans: Loans<'body>,
    pub(in crate::flow) held: ForwardResults<LoanState>,
    /// Which storage holds a value at every point of the body. The end of a value that isn't there runs no code.
    pub(in crate::flow) initialized: ForwardResults<InitializationState>,
}

impl<'body> BodyLoans<'body> {
    /// Solves the loans of one body.
    pub fn new(
        unit: &'body MirUnit,
        facts: &'body BodyFacts,
        values: &'body SemanticValueStore,
        rules: BorrowRules<'body>,
    ) -> Self {
        let initialized = solve_forward(unit, facts, &InitializationAnalysis::new(unit, facts));
        let mut loans = Loans::new(unit, facts, values, rules);

        loans.empty_ends = EmptyEnds::new(unit, facts, &initialized);

        Self {
            held: solve_forward(unit, facts, &LoanAnalysis::new(unit, facts, &loans)),
            initialized,
            loans,
        }
    }

    /// Solves the loans of a body again after some of its copies became moves.
    pub fn with_facts(&self, unit: &'body MirUnit, facts: &'body BodyFacts, values: &'body SemanticValueStore) -> Self {
        Self::new(unit, facts, values, self.loans.rules)
    }

    /// Returns the parts that the body doesn't name itself, but that it or its calls can change: those below borrowed
    /// places that writes through shared borrows change, and those that declarations name.
    pub fn changed_parts(&self) -> BTreeSet<StorageProjection> {
        (0..self.loans.loans.len())
            .filter_map(|index| self.loans.shared_changes(LoanId::from_index(index)).1)
            .flat_map(|paths| paths.iter().flat_map(|path| path.iter().copied()).collect::<Vec<_>>())
            .chain(
                self.loans
                    .rules
                    .named_projections()
                    .filter_map(|projection| typed_component(projection.kind())),
            )
            .collect()
    }

    /// Returns whether only a proof shows that the body keeps what its declaration says about borrows: an `isolated(...)`
    /// postcondition, or which elements a result may borrow.
    pub fn need_proofs(&self) -> bool {
        self.loans.keeps_elements() || self.loans.rules.body.is_some_and(|declared| !declared.isolated.is_empty())
    }

    /// Returns what the body may change, when a clause of its declaration says it.
    pub fn declared_writes(&self) -> Option<&'body WriteSet> {
        self.loans.rules.body.and_then(|declared| declared.writes.as_ref())
    }
}
