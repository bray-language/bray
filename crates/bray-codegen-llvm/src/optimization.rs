mod address;
mod arm;
mod boolean;
mod choice;
mod detour;
mod elements;
mod failure;
#[cfg(test)]
mod fixture;
mod lent;
mod outcome;
mod pipeline;
mod product;
mod rare;
mod storage;
mod sum;

pub(crate) use elements::Elements;
pub(crate) use pipeline::{optimize_module, optimizes_for_speed};
