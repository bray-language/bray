use bray_bound_tree::{BoundExecutionSite, BoundExpressionId, SelectedCall, StorageAccessPurpose};
use bray_compiler_known::RepresentationRole;
use bray_ir::{MirBlockId, MirOperand, MirProjectionKind};
use bray_symbols::{BorrowKind, TypeId};

use super::super::super::super::LoweringError;
use super::super::super::super::block::LoweredExpression;
use super::super::super::super::lowerer::Lowerer;
use crate::synthetic::IterationLowerer;

impl Lowerer<'_> {
    /// Lowers the range that a loop borrows. Its cursor is a copy of the range.
    pub(super) fn lower_borrowed_range(
        &mut self,
        invocation: BoundExecutionSite,
        expression: BoundExpressionId,
        kind: BorrowKind,
        current: MirBlockId,
    ) -> Result<LoweredExpression, LoweringError> {
        let plan = self.storage_access_plan(invocation, |purpose| purpose == StorageAccessPurpose::Borrow(kind));

        self.lower_materialized_access_place_with(expression, plan.access(), current, |lowerer, current, place| {
            let source = lowerer.expression_source(expression);

            Ok(LoweredExpression::continuing(current, Some(MirOperand::Copy(place)), source))
        })
    }

    /// Copies the range behind a borrow, as the cursor over it.
    pub(super) fn borrowed_range(
        &mut self,
        id: BoundExpressionId,
        block: MirBlockId,
        borrow: &MirOperand,
        range: TypeId,
    ) -> Result<MirOperand, LoweringError> {
        let borrow = self.iteration_lowering(id).operand_place(block, borrow)?;

        Ok(MirOperand::Copy(borrow.project(MirProjectionKind::Dereference, range)))
    }

    pub(super) fn lower_range_next_call(
        &mut self,
        id: BoundExpressionId,
        current: MirBlockId,
        selection: &SelectedCall,
    ) -> Result<LoweredExpression, LoweringError> {
        let receiver = selection
            .receiver()
            .unwrap_or_else(|| panic!("lowering contract violation: MissingSemanticSelection {value:?}", value = id));

        let source = self.expression_source(id);

        let (lowered, _) = self.lower_selected_receiver_input(id, selection, receiver, current, &source)?;

        let Some(current) = lowered.block else {
            return Ok(lowered);
        };

        let operand = lowered.value.expect("range next retains its staged receiver");
        let cursor = self.staged_receiver_target(&operand, receiver.target_type());

        let result = self.expression_type(id);

        let (block, value) = self.iteration_lowering(id).range_next(current, &cursor, result)?;

        Ok(LoweredExpression::continuing(block, Some(value), source))
    }

    /// Lowers the steps of a built-in cursor as part of an expression.
    pub(in crate::lowering::expression::control) fn iteration_lowering(
        &mut self,
        id: BoundExpressionId,
    ) -> IterationLowerer<'_> {
        let source = self.expression_source(id);

        IterationLowerer {
            values: self.input.semantic_values(),
            symbols: self.input.available_compiler_known_symbols(),
            builder: &mut self.builder,
            source,
        }
    }

    pub(super) fn is_range_type(&self, ty: bray_symbols::TypeId) -> bool {
        let data = self.input.semantic_values().type_data(ty);

        let bray_symbols::TypeData::Named { definition, .. } = data else {
            return false;
        };

        let role = match definition {
            bray_symbols::NamedTypeSymbolId::Struct(definition) => {
                self.input.available_compiler_known_symbols().symbol_representation(*definition)
            }
            bray_symbols::NamedTypeSymbolId::Union(definition) => {
                self.input.available_compiler_known_symbols().symbol_representation(*definition)
            }
        };

        role == Some(RepresentationRole::Range)
    }
}
