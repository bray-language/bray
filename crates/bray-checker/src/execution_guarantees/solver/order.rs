//! Comparisons and integer arithmetic.

mod chains;
mod differences;
mod heights;
mod levels;
mod limits;
mod links;
mod names;
mod reach;
mod terms;
mod ties;

pub(super) use levels::{Learned, Limits, LimitsMark};
pub(super) use limits::Comparison;
pub(super) use names::NameLevels;
pub(super) use terms::{Term, Terms};
