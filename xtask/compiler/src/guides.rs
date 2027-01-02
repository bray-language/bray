//! Checks that the programs in the guides work and that the guides quote Bray correctly.
//!
//! A lesson follows one page like a reader. It takes the code blocks of the page in their order, changes a project the
//! way the text describes, and notes what each quoted output must match. Then the checks run in parallel.

mod check;
mod command;
mod learn_bray;
mod lesson;
mod project;
mod rust_developers;
mod source;

pub(crate) use command::run;
