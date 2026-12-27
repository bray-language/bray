//! Types that lead back to themselves in a way that a type can't.

mod check;
mod shared_owners;
mod total_functions;
mod type_members;

pub(in crate::compilation) use check::TELLING_VERSIONS;
pub(in crate::compilation) use type_members::named_type_members;
