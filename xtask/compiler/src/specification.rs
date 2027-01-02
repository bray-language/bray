//! Checks the Bray examples in the specification and in the other documentation.
//!
//! Most examples are fragments. They leave out the function around a statement, imports, or the declaration of a type
//! that the text only mentions. The check therefore looks for the place in a program where the lines of an example can
//! stand, and then it ignores what the missing lines cause. Everything else must hold: the example parses, it has the
//! format that the formatter writes, and Bray rejects exactly the lines that the example marks as rejected.

mod block;
mod check;
mod command;
mod context;

pub(crate) use command::run;
