use bray_symbols::TypeId;
use bray_testing::test_bound_unit;

use super::super::{MirCleanupPlan, MirCleanupScalars, elaborate_cleanup};
use crate::test_support::{test_constant_value, test_other_type, test_target, test_type};
use crate::{
    MirBlockId, MirBlockKind, MirCleanupPhase, MirEdge, MirImmediateValue, MirOperand, MirOperationId,
    MirOperationKind, MirPlace, MirProjectionKind, MirSourceAnchor, MirStorageKind, MirStoreKind, MirTerminatorKind,
    MirUnit, MirUnitBuilder, MirUnitKind,
};

pub(super) struct Body {
    pub(super) builder: MirUnitBuilder,
    pub(super) source: MirSourceAnchor,
    pub(super) ty: TypeId,
    pub(super) flag_type: TypeId,
}

impl Body {
    pub(super) fn new() -> Self {
        Self::of_kind(MirUnitKind::Synchronous)
    }

    pub(super) fn of_kind(kind: MirUnitKind) -> Self {
        let bound = test_bound_unit(51);

        Self {
            builder: MirUnitBuilder::for_bound(
                bray_mir_construction::MirConstructionCapability::obtain(),
                bound.identity(),
                kind,
                test_target(),
            ),
            source: MirSourceAnchor::from(bound.key().source()),
            ty: test_type(),
            flag_type: test_other_type(),
        }
    }

    pub(super) fn storage(&mut self, kind: MirStorageKind) -> MirPlace {
        let storage = self
            .builder
            .push_storage(self.source.clone(), kind, self.ty)
            .expect("storage fits");

        MirPlace::new(storage, [], self.ty)
    }

    pub(super) fn block(&mut self) -> MirBlockId {
        self.builder
            .push_block(self.source.clone(), MirBlockKind::Ordinary)
            .expect("block fits")
    }

    pub(super) fn push(&mut self, block: MirBlockId, kind: MirOperationKind) -> MirOperationId {
        self.builder
            .push_operation(block, self.source.clone(), kind, None)
            .expect("operation fits")
            .operation()
    }

    pub(super) fn store(&mut self, block: MirBlockId, destination: &MirPlace, value: MirOperand) {
        let kind = MirStoreKind::Initialize;

        self.push(block, MirOperationKind::Store { kind, destination: destination.clone(), value });
    }

    pub(super) fn candidate(&mut self, block: MirBlockId, phase: MirCleanupPhase, owner: &MirPlace) -> MirOperationId {
        let candidate = self.push(
            block,
            MirOperationKind::Cleanup { phase, place: owner.clone(), collection: None },
        );

        self.builder.mark_cleanup_candidate(block, crate::MirCleanupExit::Successful);

        candidate
    }

    pub(super) fn end(&mut self, block: MirBlockId, kind: MirTerminatorKind) {
        self.builder.set_terminator(block, self.source.clone(), kind);
    }
}

pub(super) const RETURN: MirTerminatorKind = MirTerminatorKind::Return { value: None };

pub(super) fn goto(target: MirBlockId) -> MirTerminatorKind {
    MirTerminatorKind::Goto(MirEdge::new(target, []))
}

/// Elaborates a body and returns it with the place of its one drop flag.
pub(super) fn elaborate(body: Body, entry: MirBlockId, plan: &MirCleanupPlan) -> (MirUnit, MirUnit, MirPlace) {
    let unit = body.builder.finish(entry);

    unit.validate().expect("the test body is valid");

    let capability = bray_mir_construction::MirConstructionCapability::obtain();
    let length = MirOperand::Constant { value: test_constant_value(), ty: body.ty };

    let scalars = MirCleanupScalars {
        flag: body.flag_type,
        zero: length.clone(),
        one: length,
    };

    let reach_target = |builder: &mut MirUnitBuilder, block: MirBlockId, source: &MirSourceAnchor, owner: &MirPlace| {
        let pointer = builder.push_storage(source.clone(), MirStorageKind::Temporary, owner.ty())?;
        let pointer = MirPlace::new(pointer, [], owner.ty());

        let store = MirOperationKind::Store {
            kind: MirStoreKind::Initialize,
            destination: pointer.clone(),
            value: MirOperand::Copy(owner.project(MirProjectionKind::OwnedStorage, owner.ty())),
        };

        builder.push_operation(block, source.clone(), store, None)?;

        Ok(pointer.project(MirProjectionKind::Dereference, owner.ty()))
    };

    let elaborated =
        elaborate_cleanup(capability, &unit, plan, &scalars, &reach_target, None).expect("the elaborated body fits");

    // Interface encoding and reconstruction rebuild each block from the unit's operation order.
    for (block, data) in elaborated.blocks_with_ids() {
        assert!(
            data.operations().is_sorted(),
            "{block:?} lists its operations in the unit's order: {:?}",
            data.operations()
        );
    }

    let (flag, _) = elaborated.storages_with_ids().last().expect("the flag is a new storage");

    (unit, elaborated, MirPlace::new(flag, [], body.flag_type))
}

/// Returns the kinds of a block's effects and its terminator.
pub(super) fn block(unit: &MirUnit, block: MirBlockId) -> (Vec<MirOperationKind>, MirTerminatorKind) {
    let data = unit.block(block).expect("the block belongs to the body");

    let operations = data
        .operations()
        .iter()
        .map(|operation| unit.operation(*operation).expect("a listed operation exists").kind().clone())
        .collect();

    (operations, data.terminator().kind().clone())
}

pub(super) fn flag_store(flag: &MirPlace, set: bool, kind: MirStoreKind) -> MirOperationKind {
    MirOperationKind::Store {
        kind,
        destination: flag.clone(),
        value: MirOperand::Immediate {
            value: MirImmediateValue::Boolean(set),
            ty: flag.ty(),
        },
    }
}

pub(super) fn successor(terminator: &MirTerminatorKind) -> MirBlockId {
    let MirTerminatorKind::Goto(edge) = terminator else {
        panic!("expected a goto, found {terminator:?}");
    };

    edge.target()
}
