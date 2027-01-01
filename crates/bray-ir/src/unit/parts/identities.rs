//! The blocks, storages and values that a copy names.

use std::collections::BTreeMap;

use bray_symbols::TypeId;

use super::semantics::PartSemantics;
use crate::unit::local_id_remap::{MirLocalIdMapping, remap_operand_ids, remap_operation, remap_terminator};
use crate::{MirBlockId, MirOperand, MirOperationKind, MirStorageId, MirTerminatorKind, MirValueId};

/// Where the loop over the parts is while a block runs. Loops over parts are never inside each other, so that a unit has
/// only one.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) enum Position {
    /// No loop runs, or the one that runs has no part yet.
    Start,
    /// The position among the parts of all cases.
    Part(usize),
    /// The loop has no part left. The case is only known in a unit that builds a value from its parts, which needs it.
    Exhausted(Option<usize>),
}

/// Leaves the local identities of a unit as they are.
pub(super) struct Probe<'a>(pub(super) &'a PartSemantics<'a>);

impl MirLocalIdMapping for Probe<'_> {
    fn block(&self, old: MirBlockId) -> MirBlockId {
        old
    }

    fn storage(&self, old: MirStorageId) -> MirStorageId {
        old
    }

    fn value(&self, old: MirValueId) -> MirValueId {
        old
    }

    fn ty(&self, old: TypeId) -> TypeId {
        self.0.ty(old)
    }

    fn callable(&self, old: crate::MirCallableReference) -> crate::MirCallableReference {
        self.0.callable(old)
    }

    fn remap_operand(&self, operand: &mut MirOperand) {
        replace_operand(operand, self, self.0);
    }
}

pub(super) fn replace_operand(operand: &mut MirOperand, ids: &impl MirLocalIdMapping, semantics: &PartSemantics<'_>) {
    remap_operand_ids(operand, ids);

    if let MirOperand::ConstantTerm { term, .. } = operand {
        *term = semantics.constant_term(*term);
    }

    if let MirOperand::Constant { ty, .. } | MirOperand::ConstantTerm { ty, .. } | MirOperand::Immediate { ty, .. } =
        operand
    {
        semantics.replace_type(ty);
    }
}

pub(super) fn replace_operation(
    kind: &mut MirOperationKind,
    ids: &impl MirLocalIdMapping,
    semantics: &PartSemantics<'_>,
) {
    remap_operation(kind, ids);
    semantics.replace_in_operation(kind);
}

pub(super) fn replace_terminator(
    kind: &mut MirTerminatorKind,
    ids: &impl MirLocalIdMapping,
    semantics: &PartSemantics<'_>,
) {
    remap_terminator(kind, ids);
    semantics.replace_in_terminator(kind);
}

/// The identities of one copy.
pub(super) struct CopyIds<'a> {
    pub(super) semantics: &'a PartSemantics<'a>,
    pub(super) position: Position,
    pub(super) blocks: &'a BTreeMap<(MirBlockId, Position), MirBlockId>,
    pub(super) storages: &'a BTreeMap<(MirStorageId, Position), MirStorageId>,
    pub(super) results: &'a BTreeMap<(MirValueId, Position), MirValueId>,
}

impl MirLocalIdMapping for CopyIds<'_> {
    fn block(&self, old: MirBlockId) -> MirBlockId {
        self.blocks.get(&(old, self.position)).copied().unwrap_or(old)
    }

    fn storage(&self, old: MirStorageId) -> MirStorageId {
        self.storages.get(&(old, self.position)).copied().unwrap_or(old)
    }

    fn value(&self, old: MirValueId) -> MirValueId {
        self.results.get(&(old, self.position)).copied().unwrap_or(old)
    }

    fn ty(&self, old: TypeId) -> TypeId {
        self.semantics.ty(old)
    }

    fn callable(&self, old: crate::MirCallableReference) -> crate::MirCallableReference {
        self.semantics.callable(old)
    }

    fn remap_operand(&self, operand: &mut MirOperand) {
        replace_operand(operand, self, self.semantics);
    }
}
