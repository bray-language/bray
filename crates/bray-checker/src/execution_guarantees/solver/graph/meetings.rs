use std::collections::BTreeSet;

use num_bigint::BigInt;

use super::super::super::ExecutionCondition;
use super::super::order::{Term, Terms};
use super::model::Graph;

/// An integer that says something about others as soon as it equals one of them.
#[derive(Clone, Eq, Hash, PartialEq)]
pub(super) enum Integer {
    /// An argument of a call or an operation, which equal arguments can replace.
    Argument(ExecutionCondition),
    /// What a constant of at least 1 divides.
    Dividend {
        divisor: BigInt,
        quotient: Term,
    },
}

impl Integer {
    const fn divisor(&self) -> Option<&BigInt> {
        match self {
            Self::Argument(_) => None,
            Self::Dividend { divisor, .. } => Some(divisor),
        }
    }
}

impl Graph {
    pub(super) fn add_arguments(&mut self, condition: &ExecutionCondition) {
        // References to equal integers are still different references.
        let values = condition
            .observations()
            .skip(1)
            .filter(|argument| !argument.is_reference() && std::ptr::eq(*argument, argument.computed_value()));

        for argument in values {
            if !self.types.is_integer(argument) {
                continue;
            }

            let term = self.terms.term(argument, &self.types);

            self.add_integer(Integer::Argument(argument.clone()), term);
        }
    }

    pub(super) fn add_dividend(&mut self, quotient: &Term, value: &Term, divisor: &Term) {
        if divisor.sum == Terms::constant(BigInt::ZERO).sum && divisor.constant > BigInt::ZERO {
            let dividend = Integer::Dividend {
                divisor: divisor.constant.clone(),
                quotient: quotient.clone(),
            };

            self.add_integer(dividend, value.clone());
        }
    }

    fn add_integer(&mut self, integer: Integer, term: Term) {
        let sum = term.sum;

        let (id, new) = self.integers.insert((integer, term));

        if new {
            let sums = self.integers_with.len().max(sum + 1);

            self.integers_with.resize_with(sums, Vec::new);
            self.integers_with[sum].push(id);
            self.compared = false;
        }
    }

    /// Finds the integers that meet an integer from `new` on, or one that the last facts changed. Each pair comes with
    /// whether the dividends of two quotients differ by their divisor, or whether the integers are equal.
    pub(super) fn meetings(&mut self, new: usize) -> Vec<([usize; 2], bool)> {
        let changed = self
            .limits
            .met()
            .iter()
            .filter_map(|sum| self.integers_with.get(*sum))
            .flatten()
            .copied()
            .chain(new..self.integers.len())
            .collect::<BTreeSet<_>>();

        let mut meetings = Vec::new();

        for id in changed {
            let (integer, term) = &self.integers.keys()[id];

            let place = self.limits.place(term);
            let divisor = integer.divisor().cloned();

            let (known, new) = self.places.insert((place.clone(), divisor.clone()));

            // The first integer stands for all others that equal it.
            if !new {
                let first = self.firsts[known];

                if first != id {
                    meetings.push(([id, first], false));
                }

                continue;
            }

            self.firsts.push(id);

            let Some(divisor) = divisor else {
                continue;
            };

            let first_at = |place: Term| {
                let known = self.places.get(&(place, Some(divisor.clone())))?;

                Some(self.firsts[known])
            };

            let lesser = first_at(place.plus(&-&divisor)).map(|lesser| ([id, lesser], true));
            let greater = first_at(place.plus(&divisor)).map(|greater| ([greater, id], true));

            meetings.extend(lesser.into_iter().chain(greater));
        }

        meetings
    }

    /// Adds what two integers say together that met.
    pub(super) fn meet(&mut self, pair: [usize; 2], is_step: bool) {
        match pair.map(|id| self.integers.keys()[id].clone()) {
            [(Integer::Argument(value), _), (Integer::Argument(other), _)] => self.replace(&[value, other]),
            [
                (Integer::Dividend { quotient, .. }, _),
                (Integer::Dividend { quotient: other, .. }, dividend),
            ] => {
                // Where `x == y + c` and `y` isn't negative, `x / c` is the same as `y / c + 1`.
                let least = is_step.then_some(dividend);

                self.add_equal_quotient(&quotient, &other.plus(&i32::from(is_step).into()), least.as_ref());
            }
            _ => unreachable!("only dividends have a divisor"),
        }
    }
}
