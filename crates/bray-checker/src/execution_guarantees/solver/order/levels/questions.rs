use hashbrown::HashSet;
use num_bigint::BigInt;

use super::super::super::range::Range;
use super::super::chains::Chains;
use super::super::limits::Comparison;
use super::super::terms::Term;
use super::model::Limits;

impl Limits {
    /// Whether the last facts say something new about a sum. They can only have decided comparisons of such sums, each
    /// from the range of one of its sides or from links between them.
    pub(in crate::execution_guarantees::solver) fn is_affected(&self, sum: usize) -> bool {
        self.is_narrowed(sum) || self.is_touched(sum)
    }

    /// The range of a sum also gets smaller with that of any sum that it is tied to.
    fn is_narrowed(&self, sum: usize) -> bool {
        let limits = self.combined();

        !self.narrowed.is_empty() && limits.ties().path(sum).any(|sum| self.narrowed.contains(&sum))
    }

    fn is_touched(&self, sum: usize) -> bool {
        !self.touched.is_empty() && self.touched.contains(&self.combined().root(sum))
    }

    /// Returns the sums that the last facts say something new about, unless there are more than `most`.
    pub(in crate::execution_guarantees::solver) fn affected(&self, most: usize) -> Option<HashSet<usize>> {
        let limits = self.combined();
        let narrowed = || self.narrowed.iter().map(|sum| limits.ties().members(*sum));

        if narrowed().map(<[_]>::len).sum::<usize>() > most {
            return None;
        }

        let mut affected = limits.all_connected(&self.touched, most)?;

        affected.extend(narrowed().flatten());

        Some(affected)
    }

    /// Whether the last facts can have made another integer equal to this one.
    pub(in crate::execution_guarantees::solver) fn may_meet(&mut self, term: &Term) -> bool {
        self.is_touched(term.sum) || self.is_narrowed(term.sum) && self.meeting_term(term).sum == 0
    }

    pub(in crate::execution_guarantees::solver) fn truth(&mut self, comparison: &Comparison) -> Option<bool> {
        let Comparison { left, right, limit, .. } = comparison;
        let limits = self.combined_mut();

        if limits.between(*left, *right).is_some_and(|known| known <= *limit) {
            return Some(true);
        }

        limits.between(*right, *left)?.plus(limit).is_impossible().then_some(false)
    }

    /// Whether two integers are equal.
    pub(in crate::execution_guarantees::solver) fn equal(&mut self, left: &Term, right: &Term) -> bool {
        if left.sum == right.sum {
            return left.constant == right.constant;
        }

        let difference = &right.constant - &left.constant;
        let limits = self.combined_mut();

        limits
            .between(left.sum, right.sum)
            .is_some_and(|limit| limit.offset <= difference)
            && limits
                .between(right.sum, left.sum)
                .is_some_and(|limit| limit.offset <= -difference)
    }

    /// Returns a sum that all sums share that links connect with this one.
    pub(in crate::execution_guarantees::solver) fn root(&mut self, sum: usize) -> usize {
        self.combined_mut().root(sum)
    }

    /// Returns a term that two integers share whenever they are equal. An integer with only one value has that value,
    /// and any other one can only equal integers that links connect it with.
    pub(in crate::execution_guarantees::solver) fn meeting_term(&mut self, term: &Term) -> Term {
        let limits = self.combined_mut();

        match limits.range(term, usize::MAX) {
            Range { minimum: Some(minimum), maximum: Some(maximum) } if minimum == maximum => {
                Term { sum: 0, constant: minimum }
            }
            _ => Term { sum: limits.root(term.sum), constant: BigInt::ZERO },
        }
    }

    /// The limits that say the most.
    pub(super) fn combined(&self) -> &Chains {
        self.shifted.as_ref().unwrap_or(&self.known)
    }

    fn combined_mut(&mut self) -> &mut Chains {
        self.shifted.as_mut().unwrap_or(&mut self.known)
    }
}
