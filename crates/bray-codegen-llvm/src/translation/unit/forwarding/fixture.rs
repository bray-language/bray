use bray_bound_tree::BoundCallResult;
use bray_ir::{
    ConversionTarget, MirBlockId, MirBlockKind, MirCall, MirCallReportEdge, MirCallTarget, MirEdge, MirOperand,
    MirOperationKind, MirPlace, MirRuntimeReference, MirSourceAnchor, MirStorageKind, MirStoreKind, MirTerminatorKind,
    MirUnit, MirUnitBuilder, MirUnitKind, MirValueId, SelectedConversion,
};
use bray_runtime_interface::RuntimeAbiRole;
use bray_symbols::BorrowKind;

pub(in crate::translation::unit) struct Fixture {
    pub(in crate::translation::unit) builder: MirUnitBuilder,
    pub(in crate::translation::unit) source: MirSourceAnchor,
    pub(in crate::translation::unit) entry: MirBlockId,
    pub(in crate::translation::unit) completed: MirBlockId,
    pub(in crate::translation::unit) panicked: MirBlockId,
    pub(in crate::translation::unit) cancelled: MirBlockId,
    pub(in crate::translation::unit) report: MirPlace,
    pub(in crate::translation::unit) primary: MirPlace,
}

impl Fixture {
    pub(in crate::translation::unit) fn block(&mut self) -> MirBlockId {
        self.builder
            .push_block(self.source.clone(), MirBlockKind::Ordinary)
            .expect("fixture block must fit its identity space")
    }

    pub(in crate::translation::unit) fn local(&mut self) -> MirPlace {
        self.storage(MirStorageKind::Local)
    }

    pub(in crate::translation::unit) fn temporary(&mut self) -> MirPlace {
        self.storage(MirStorageKind::Temporary)
    }

    fn storage(&mut self, kind: MirStorageKind) -> MirPlace {
        let ty = self.report.ty();

        let storage = self
            .builder
            .push_storage(self.source.clone(), kind, ty)
            .expect("fixture storage must fit its identity space");

        MirPlace::new(storage, [], ty)
    }

    pub(in crate::translation::unit) fn parameter(&mut self, block: MirBlockId) -> MirValueId {
        self.builder
            .push_block_parameter(block, self.source.clone(), self.report.ty())
            .expect("fixture parameter must fit its identity space")
    }

    pub(in crate::translation::unit) fn call(
        &mut self,
        block: MirBlockId,
        arguments: impl IntoIterator<Item = MirOperand>,
    ) -> MirValueId {
        let ty = self.report.ty();
        let abi = self.builder.target().runtime_abi();

        let call = MirCall::protocol(
            MirCallTarget::Runtime(MirRuntimeReference::new(RuntimeAbiRole::PanicPropagation, abi)),
            BoundCallResult::Immediate(ty),
            arguments,
            [],
        );

        self.builder
            .push_operation(block, self.source.clone(), MirOperationKind::Call(Box::new(call)), Some(ty))
            .expect("fixture operation must fit its identity space")
            .result()
            .expect("the fixture call has a result")
    }

    /// Adds an operation that wraps a value as present.
    pub(in crate::translation::unit) fn present(&mut self, block: MirBlockId, operand: MirOperand) -> MirValueId {
        let ty = self.report.ty();
        let conversion = SelectedConversion::new(ty, ty, ConversionTarget::NullablePresent);

        self.builder
            .push_operation(
                block,
                self.source.clone(),
                MirOperationKind::Convert { operand, conversion },
                Some(ty),
            )
            .expect("fixture operation must fit its identity space")
            .result()
            .expect("a conversion has a result")
    }

    pub(in crate::translation::unit) fn borrow(&mut self, block: MirBlockId, place: &MirPlace) -> MirValueId {
        self.builder
            .push_operation(
                block,
                self.source.clone(),
                MirOperationKind::Borrow { kind: BorrowKind::Shared, place: place.clone() },
                Some(place.ty()),
            )
            .expect("fixture operation must fit its identity space")
            .result()
            .expect("a borrow has a result")
    }

    pub(in crate::translation::unit) fn store(&mut self, block: MirBlockId, destination: &MirPlace, value: MirOperand) {
        self.builder
            .push_operation(
                block,
                self.source.clone(),
                MirOperationKind::Store {
                    kind: MirStoreKind::Initialize,
                    destination: destination.clone(),
                    value,
                },
                None,
            )
            .expect("fixture operation must fit its identity space");
    }

    pub(in crate::translation::unit) fn end(&mut self, block: MirBlockId, terminator: MirTerminatorKind) {
        self.builder.set_terminator(block, self.source.clone(), terminator);
    }

    pub(in crate::translation::unit) fn branch(&mut self, block: MirBlockId, then_edge: MirEdge, else_edge: MirEdge) {
        let condition = MirOperand::Copy(self.report.clone());

        self.end(block, MirTerminatorKind::Branch { condition, then_edge, else_edge });
    }

    pub(in crate::translation::unit) fn returning(&mut self, block: MirBlockId, value: MirOperand) {
        self.end(block, MirTerminatorKind::Return { value: Some(value) });
    }

    pub(in crate::translation::unit) fn finish(self) -> MirUnit {
        self.builder.finish(self.entry)
    }
}

/// A checked call whose panic route moves its report into a primary slot and propagates it.
pub(in crate::translation::unit) fn fixture() -> Fixture {
    let bound = bray_testing::test_bound_unit(612);
    let source = MirSourceAnchor::from(bound.key().source());
    let target = bray_testing::test_mir_target();
    let runtime = target.runtime_abi();

    let mut builder = MirUnitBuilder::for_bound(
        bray_mir_construction::MirConstructionCapability::obtain(),
        bound.identity(),
        MirUnitKind::Synchronous,
        target,
    );

    let [entry, completed, panicked, cancelled] = std::array::from_fn(|_| {
        builder
            .push_block(source.clone(), MirBlockKind::Ordinary)
            .expect("fixture block must fit its identity space")
    });

    let ty = bray_testing::test_mir_type();

    let [report, primary] = std::array::from_fn(|_| {
        let storage = builder
            .push_storage(source.clone(), MirStorageKind::Temporary, ty)
            .expect("fixture storage must fit its identity space");

        MirPlace::new(storage, [], ty)
    });

    builder
        .push_operation(
            entry,
            source.clone(),
            MirOperationKind::AdmitOutgoing {
                owner: bray_ir::MirOutgoingOwner::Value(ty),
                runtime: MirRuntimeReference::new(RuntimeAbiRole::OutgoingAdmission, runtime),
            },
            None,
        )
        .expect("fixture operation must fit its identity space");

    builder
        .push_operation(
            panicked,
            source.clone(),
            MirOperationKind::Store {
                kind: MirStoreKind::Initialize,
                destination: primary.clone(),
                value: MirOperand::Move(report.clone()),
            },
            None,
        )
        .expect("fixture operation must fit its identity space");

    let propagation = MirRuntimeReference::new(RuntimeAbiRole::PanicPropagation, runtime);

    let terminators = [
        (
            entry,
            MirTerminatorKind::CheckCallOutcome {
                completed: MirEdge::new(completed, []),
                panicked: MirCallReportEdge::new(MirEdge::new(panicked, []), report.clone()),
                cancelled: MirCallReportEdge::new(MirEdge::new(cancelled, []), report.clone()),
                returned_input: None,
            },
        ),
        (completed, MirTerminatorKind::Return { value: None }),
        (
            panicked,
            MirTerminatorKind::PropagatePanic {
                report: MirOperand::Move(primary.clone()),
                runtime: propagation,
            },
        ),
        (cancelled, MirTerminatorKind::Unreachable),
    ];

    for (block, terminator) in terminators {
        builder.set_terminator(block, source.clone(), terminator);
    }

    Fixture {
        builder,
        source,
        entry,
        completed,
        panicked,
        cancelled,
        report,
        primary,
    }
}

/// Adds a block that constructs a report and hands it to `finish`.
pub(in crate::translation::unit) fn constructed(
    finish: impl FnOnce(&mut MirUnitBuilder, MirBlockId, MirOperand, &MirPlace),
) -> (MirUnit, bray_ir::MirOperationId, MirBlockId, MirPlace) {
    let Fixture { mut builder, source, entry, primary, .. } = fixture();

    let block = builder
        .push_block(source.clone(), MirBlockKind::Ordinary)
        .expect("fixture block must fit its identity space");

    let construction = builder
        .push_operation(
            block,
            source,
            MirOperationKind::PanicReport {
                cause: bray_ir::MirPanicCause::Assertion(None),
                place: bray_ir::MirPanicPlace::Own,
            },
            Some(primary.ty()),
        )
        .expect("fixture operation must fit its identity space");

    let report = MirOperand::Value(construction.result().expect("report construction publishes its report"));

    finish(&mut builder, block, report, &primary);

    (builder.finish(entry), construction.operation(), block, primary)
}
