use bray_bound_tree::BoundCallResult;
use bray_compiler_known::RepresentationRole;
use bray_ir::{
    MirBinaryOperator, MirBlockId, MirCall, MirCallReportEdge, MirCallTarget, MirCallableReference, MirEdge,
    MirOperand, MirOperationKind, MirPatternPredicate, MirPlace, MirProjectionKind, MirRuntimeReference,
    MirStorageKind, MirTerminatorKind,
};
use bray_runtime_interface::RuntimeAbiRole;
use bray_symbols::{BorrowKind, CallableAbi, TypeData, TypeId};

use super::body::{Body, Decided};
use super::form::TypeFormPart;
use crate::SyntheticLoweringError;

impl Body<'_> {
    /// Compares two values with the same parts, which `projection` selects by position, and returns the block where all
    /// of them are equal.
    pub(super) fn compare_fields(
        &mut self,
        entry: MirBlockId,
        operands: &[MirPlace; 2],
        parts: &[TypeFormPart],
        projection: impl Fn(u32) -> MirProjectionKind,
    ) -> Result<MirBlockId, SyntheticLoweringError> {
        let mut block = entry;

        for (part, position) in parts.iter().copied().zip(0..) {
            let ty = part.requirement.subject();
            let places = operands.each_ref().map(|operand| operand.project(projection(position), ty));

            block = self.compare_pair(block, part, places)?;
        }

        Ok(block)
    }

    /// Compares one pair of parts and returns the block where they are equal. The body has returned for any other pair.
    pub(super) fn compare_pair(
        &mut self,
        block: MirBlockId,
        part: TypeFormPart,
        places: [MirPlace; 2],
    ) -> Result<MirBlockId, SyntheticLoweringError> {
        if self.compares_directly(places[0].ty()) {
            return self.compare_numbers(block, places.map(MirOperand::Copy));
        }

        let (completed, value) = self.call_part(block, part, places)?;

        self.continue_when_equal(completed, value)
    }

    /// Whether one instruction compares two values of a type, so that a call of its trait function would only cost
    /// time.
    pub(super) fn compares_directly(&self, ty: TypeId) -> bool {
        use RepresentationRole::{ScalarBool, ScalarChar, ScalarR32, ScalarR64};

        self.symbols
            .type_representation(self.values, ty)
            .is_some_and(|role| match role {
                ScalarBool | ScalarChar => true,
                // Two of these numbers can have no order.
                ScalarR32 | ScalarR64 => self.ordering.is_none(),
                role => role.integer_representation().is_some(),
            })
    }

    /// Compares two numbers and returns the block where they are equal. The body has returned for any other pair.
    pub(super) fn compare_numbers(
        &mut self,
        block: MirBlockId,
        [left, right]: [MirOperand; 2],
    ) -> Result<MirBlockId, SyntheticLoweringError> {
        let equal = self.value(
            block,
            MirOperationKind::Binary {
                operator: MirBinaryOperator::Equal,
                left: left.clone(),
                right: right.clone(),
            },
            self.boolean,
        )?;

        let [equal, different] = self.branch(block, equal)?;

        if self.ordering.is_none() {
            self.decide(different, Decided::Less)?;

            return Ok(equal);
        }

        let less = self.less(different, left, right)?;

        let [less, greater] = self.branch(different, less)?;

        self.decide(less, Decided::Less)?;
        self.decide(greater, Decided::Greater)?;

        Ok(equal)
    }

    /// Calls the part's `equals` or `compare` on borrows of two part places, and forwards a panic or cancellation of
    /// the call. Returns the block where the call completed and its result.
    pub(super) fn call_part(
        &mut self,
        block: MirBlockId,
        part: TypeFormPart,
        parts: [MirPlace; 2],
    ) -> Result<(MirBlockId, MirOperand), SyntheticLoweringError> {
        let [left, right] = parts.map(|place| {
            let borrow = self
                .values
                .intern_type(TypeData::Borrow { kind: BorrowKind::Shared, target: place.ty() })
                .map_err(SyntheticLoweringError::SemanticValue)?;

            self.value(block, MirOperationKind::Borrow { kind: BorrowKind::Shared, place }, borrow)
        });

        let call = MirCall::protocol(
            MirCallTarget::Direct(MirCallableReference::new(part.member, CallableAbi::Bray)),
            BoundCallResult::Immediate(self.result),
            [left?, right?],
            [],
        )
        .with_trait_dispatch(part.requirement);

        let value = self.value(block, MirOperationKind::Call(Box::new(call)), self.result)?;

        let completed = self.block()?;

        let result = self
            .builder
            .push_block_parameter(completed, self.source.clone(), self.result)
            .map_err(SyntheticLoweringError::Capacity)?;

        let report = self
            .builder
            .push_storage(self.source.clone(), MirStorageKind::Temporary, self.report)
            .map_err(SyntheticLoweringError::Capacity)?;

        let report = MirPlace::new(report, [], self.report);

        let panicked = self.block()?;
        let cancelled = self.block()?;

        self.builder.set_terminator(
            block,
            self.source.clone(),
            MirTerminatorKind::CheckCallOutcome {
                completed: MirEdge::new(completed, [value]),
                panicked: MirCallReportEdge::new(MirEdge::new(panicked, []), report.clone()),
                cancelled: MirCallReportEdge::new(MirEdge::new(cancelled, []), report.clone()),
                returned_input: None,
            },
        );

        let runtime = MirRuntimeReference::new(RuntimeAbiRole::PanicPropagation, self.builder.target().runtime_abi());

        self.builder.set_terminator(
            panicked,
            self.source.clone(),
            MirTerminatorKind::PropagatePanic { report: MirOperand::Move(report.clone()), runtime },
        );

        self.builder.set_terminator(
            cancelled,
            self.source.clone(),
            MirTerminatorKind::PropagateCancellation { report: MirOperand::Move(report), runtime },
        );

        Ok((completed, MirOperand::Value(result)))
    }

    /// Returns `value` unless it says that the pair is equal, and otherwise continues at the returned block.
    pub(super) fn continue_when_equal(
        &mut self,
        block: MirBlockId,
        value: MirOperand,
    ) -> Result<MirBlockId, SyntheticLoweringError> {
        let Some((ordering, ordering_type)) = self.ordering else {
            let [equal, unequal] = self.branch(block, value)?;

            self.decide(unequal, Decided::Less)?;

            return Ok(equal);
        };

        let order = self.store(block, value, self.result)?;
        let present_order = order.project(MirProjectionKind::NullableValue, ordering_type);
        let next = self.block()?;
        let decided = self.block()?;

        let present = if self.is_total {
            block
        } else {
            let present = self.block()?;

            self.builder.set_terminator(
                block,
                self.source.clone(),
                MirTerminatorKind::PatternBranch {
                    subject: MirOperand::Copy(order.clone()),
                    predicate: MirPatternPredicate::NullablePresent,
                    matched: MirEdge::new(present, []),
                    unmatched: MirEdge::new(decided, []),
                },
            );

            present
        };

        self.builder.set_terminator(
            present,
            self.source.clone(),
            MirTerminatorKind::PatternBranch {
                subject: MirOperand::Copy(present_order.clone()),
                predicate: MirPatternPredicate::ActiveUnionVariant(ordering.equal_variant()),
                matched: MirEdge::new(next, []),
                unmatched: MirEdge::new(decided, []),
            },
        );

        let decisive = if self.is_total {
            present_order
        } else {
            order
        };

        self.ret(decided, MirOperand::Copy(decisive));

        Ok(next)
    }
}
