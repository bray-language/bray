//! Lets sums in loops use vector instructions, although each addition checks for an overflow.

mod groups;
mod reads;
mod recognition;

pub(super) use groups::add_in_groups;
