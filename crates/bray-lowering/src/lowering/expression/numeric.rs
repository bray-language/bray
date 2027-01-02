use std::iter;

use bray_bound_tree::{BoundExpressionId, SelectedArgument, SelectedCall};
use bray_compiler_known::ImplementationHook;
use bray_ir::{MirBlockId, MirImmediateValue, MirNumericConversionKind, MirOperand, MirOperationKind, MirSourceAnchor};
use bray_symbols::{CallableInstanceData, NumericDomain};

use super::super::LoweringError;
use super::super::block::LoweredExpression;
use super::super::lowerer::Lowerer;
use super::core::operation_contract;
use crate::synthetic::integer::{is_single_operation, single_operation};

impl Lowerer<'_> {
    pub(super) fn lower_numeric_call(
        &mut self,
        id: BoundExpressionId,
        mut current: MirBlockId,
        source: MirSourceAnchor,
        selection: &SelectedCall,
    ) -> Result<Option<LoweredExpression>, LoweringError> {
        // Callable values invoke their demanded compiler-provided body through the ordinary call path.
        let (Some(hook), Some(contract)) = (selection.implementation_hook(), operation_contract(selection)) else {
            return Ok(None);
        };

        if hook.is_numeric_support_query() {
            return Ok(self.lower_support_query(id, current, source, contract.callable(), hook));
        }

        if let Some(value) = self.lower_integer_operation(id, current, &source, selection, hook)? {
            return Ok(Some(value));
        }

        let is_domain_query = hook.is_numeric_domain_query();

        // The comparisons of a domain query show the flow checker what its answer says about the value.
        if !(hook == ImplementationHook::NumericTruncate
            || is_domain_query
                && crate::numeric::can_lower_directly(
                    self.input.semantic_values(),
                    contract.callable(),
                    selection.receiver().map(|receiver| receiver.target_type()),
                    hook,
                ))
        {
            return Ok(None);
        }

        let lowered = match (selection.receiver(), selection.arguments()) {
            (Some(receiver), []) => self.lower_receiver_value(receiver, current)?,
            (None, [argument @ SelectedArgument::Explicit { .. }]) => {
                self.lower_selected_argument_input(id, argument, current, &source)?
            }
            _ => panic!("a checked numeric conversion or its domain query has one explicit scalar input"),
        };

        let Some(block) = lowered.block else {
            return Ok(Some(lowered));
        };

        current = block;

        let operand = lowered.value.expect("checked numeric input retains its staged scalar value");

        if is_domain_query {
            let ty = self.builder.operand_type(&operand);
            let result = self.expression_type(id);

            let value = crate::numeric::lower_numeric_value(
                self.input.semantic_values(),
                self.input.available_compiler_known_symbols(),
                contract.callable(),
                hook,
                self.input.target().machine().pointer_width_bits().get(),
                Some((operand, ty)),
                result,
                |operation, ty| {
                    self.push_typed_value_operation(id, current, Self::retained_source(&source), operation, ty)
                },
                LoweringError::from,
            )?;

            return Ok(Some(LoweredExpression::continuing(current, Some(value), source)));
        }

        current = self.lower_primitive_requirements(id, current, &source, selection, std::slice::from_ref(&operand))?;

        let value = self.push_typed_value_operation(
            id,
            current,
            Self::retained_source(&source),
            MirOperationKind::NumericConversion {
                kind: MirNumericConversionKind::Truncate,
                operand,
                contract: Some(contract),
            },
            self.expression_type(id),
        )?;

        Ok(Some(LoweredExpression::continuing(current, Some(value), source)))
    }

    /// Lowers a call of a number method that is one operation of the machine, for a known integer type.
    fn lower_integer_operation(
        &mut self,
        id: BoundExpressionId,
        mut current: MirBlockId,
        source: &MirSourceAnchor,
        selection: &SelectedCall,
        hook: ImplementationHook,
    ) -> Result<Option<LoweredExpression>, LoweringError> {
        let result = self.expression_type(id);

        let is_known = self
            .input
            .available_compiler_known_symbols()
            .type_representation(self.input.semantic_values(), result)
            .is_some_and(|representation| representation.integer_representation().is_some());

        let (true, Some(receiver)) = (is_known && is_single_operation(hook), selection.receiver()) else {
            return Ok(None);
        };

        let mut operands = Vec::with_capacity(1 + selection.arguments().len());

        for argument in iter::once(None).chain(selection.arguments().iter().map(Some)) {
            let lowered = match argument {
                None => self.lower_receiver_value(receiver, current)?,
                Some(argument) => self.lower_selected_argument_input(id, argument, current, source)?,
            };

            let Some(block) = lowered.block else {
                return Ok(Some(lowered));
            };

            current = block;
            operands.push(lowered.value.expect("an integer operand has a value"));
        }

        let value = self.push_typed_value_operation(
            id,
            current,
            Self::retained_source(source),
            single_operation(hook, operands),
            result,
        )?;

        Ok(Some(LoweredExpression::continuing(
            current,
            Some(value),
            Self::retained_source(source),
        )))
    }

    /// Answers whether a policy converts one type to another, when the call names both.
    fn lower_support_query(
        &self,
        id: BoundExpressionId,
        current: MirBlockId,
        source: MirSourceAnchor,
        callable: CallableInstanceData,
        hook: ImplementationHook,
    ) -> Option<LoweredExpression> {
        if !crate::numeric::can_lower_directly(self.input.semantic_values(), callable, None, hook) {
            return None;
        }

        let supported = NumericDomain::for_instance(
            self.input.semantic_values(),
            self.input.available_compiler_known_symbols(),
            callable,
            None,
            hook,
            self.input.target().machine().pointer_width_bits().get(),
        )
        .is_some();

        let value = MirOperand::Immediate {
            value: MirImmediateValue::Boolean(supported),
            ty: self.expression_type(id),
        };

        Some(LoweredExpression::continuing(current, Some(value), source))
    }
}
