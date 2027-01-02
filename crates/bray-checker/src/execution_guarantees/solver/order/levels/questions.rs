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
        !self.touched.is_empty() && self.combined().ties().path(sum).any(|sum| self.touched.contains(&sum))
    }

    /// Returns the sums that the last facts say something new about, unless there are more than `most`.
    pub(in crate::execution_guarantees::solver) fn affected(&self, most: usize) -> Option<HashSet<usize>> {
        let limits = self.combined();
        let members = || self.narrowed.iter().chain(&self.touched).map(|sum| limits.ties().members(*sum));
        let count = members().map(<[_]>::len).sum::<usize>();

        (count <= most).then(|| members().flatten().copied().collect())
    }

    /// Returns the sums with a value that can have become equal to others through the last facts.
    pub(in crate::execution_guarantees::solver) fn met(&self) -> HashSet<usize> {
        let limits = self.combined();
        let is_fixed = |sum: &&usize| self.place(&Term { sum: **sum, constant: BigInt::ZERO }).sum == 0;

        let fixed = self
            .narrowed
            .iter()
            .filter(is_fixed)
            .flat_map(|sum| limits.ties().members(*sum));

        fixed.chain(&self.met).copied().collect()
    }

    pub(in crate::execution_guarantees::solver) fn truth(&mut self, comparison: &Comparison) -> Option<bool> {
        let Comparison { left, right, limit, .. } = comparison;
        let limits = self.combined_mut();

        if limits.between(*left, *right).is_some_and(|known| known <= *limit) {
            return Some(true);
        }

        limits.between(*right, *left)?.plus(limit).is_impossible().then_some(false)
    }

    /// Returns a term that two integers share exactly when they are equal. An integer with only one value has that value.
    pub(in crate::execution_guarantees::solver) fn place(&self, term: &Term) -> Term {
        let limits = self.combined();

        match limits.range(term, usize::MAX) {
            Range { minimum: Some(minimum), maximum: Some(maximum) } if minimum == maximum => {
                Term { sum: 0, constant: minimum }
            }
            _ => {
                let (sum, offset) = limits.equal().of(term.sum);

                Term { sum, constant: offset + &term.constant }
            }
        }
    }

    /// The limits that say the most.
    pub(super) fn combined(&self) -> &Chains {
        self.shifted.as_ref().unwrap_or(&self.known)
    }

    pub(super) fn combined_mut(&mut self) -> &mut Chains {
        self.shifted.as_mut().unwrap_or(&mut self.known)
    }
}
