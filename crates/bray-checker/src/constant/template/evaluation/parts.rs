//! Loops over the parts of a constant value.

use std::sync::Arc;

use bray_bound_tree::CheckedTemplateNodeId;
use bray_symbols::{
    BorrowKind, ConstantPlaceStep, ConstantValueId, ConstantValueKind, GenericSubstitutionId, TypeData, TypeId,
    UnionVariantSymbolId,
};

use super::evaluator::TemplateEvaluator;
use super::support::{TemplateEvaluationFailure, template_index};
use crate::constant::call::ConstantPart;
use crate::constant::memory;
use crate::{CheckerRequestContext, constant::call::ConstantParts};

/// A loop over the parts of a value.
#[derive(Clone)]
pub(super) struct PartsLoop {
    /// The value that has the parts.
    whole: ConstantValueId,
    parts: Arc<ConstantParts>,
    /// The parts that the value doesn't have or that the loop already gave.
    passed: usize,
    /// The part of this round.
    current: Option<GenericSubstitutionId>,
}

impl PartsLoop {
    /// Returns what the parameter for the type of a part stands for in this round.
    pub(super) fn part(&self) -> Option<GenericSubstitutionId> {
        self.current
    }

    /// Moves to the next part that a value with this variant has.
    fn step(&mut self, variant: Option<UnionVariantSymbolId>) -> Option<ConstantPart> {
        let (skipped, part) = self.parts[self.passed..]
            .iter()
            .enumerate()
            .find(|(_, part)| part.variant == variant)?;

        self.passed += skipped + 1;
        self.current = Some(part.substitution);

        Some(*part)
    }
}

impl<C: CheckerRequestContext + ?Sized> TemplateEvaluator<'_, C> {
    /// Starts a loop over the parts of the value that `whole` borrows. Returns the cursor of the loop.
    pub(super) fn start_parts(
        &mut self,
        owner: CheckedTemplateNodeId,
        whole: ConstantValueId,
    ) -> Result<ConstantValueId, TemplateEvaluationFailure> {
        self.parts = None;

        let cursor = self.template().nodes()[template_index(owner.raw())].ty();

        let arguments = self
            .substitution
            .expect("a loop over parts belongs to an implementation with parameters");

        let parts = self
            .resolver
            .constant_parts(cursor, arguments)
            .map_err(|error| self.record_query_failure(error))?;

        self.diagnostics.add_range(parts.diagnostics().iter().cloned());

        if self.diagnostics.has_errors() {
            return Err(TemplateEvaluationFailure::Diagnosed);
        }

        let cursor = self.instantiate_type(cursor)?;

        self.parts = Some(PartsLoop {
            whole: self.context.semantic_values().observed_constant_value(whole),
            // The list is shared.
            parts: Arc::clone(parts.value()),
            passed: 0,
            current: None,
        });

        // The evaluation has the position of the cursor, because the type of its next part depends on it.
        Ok(self.intern_value(cursor, ConstantValueKind::product([])))
    }

    /// Gives the next part of the innermost loop over parts.
    pub(super) fn next_part(&mut self) -> Result<ConstantValueId, TemplateEvaluationFailure> {
        let values = self.context.semantic_values();
        let started = "a loop over parts starts before its first step";
        let whole = self.parts.as_ref().expect(started).whole;
        let variant = self.union_variant(whole);
        let parts = self.parts.as_mut().expect(started);

        let Some(part) = parts.step(variant) else {
            parts.current = None;

            let ty = values.constant_value_data(whole).ty();

            return Ok(self.intern_value(self.nullable_borrow(ty).1, ConstantValueKind::NullableAbsent));
        };

        let Some(step) = part.step else {
            return Err(TemplateEvaluationFailure::invalid_expression(
                bray_diagnostics::DiagnosticExpressionCategory::MemberAccess,
            ));
        };

        let (borrow, nullable) = self.nullable_borrow(part.ty);

        let value = self.intern_value(borrow, ConstantValueKind::Borrowed(memory::part(values, whole, step)));

        Ok(self.intern_value(nullable, ConstantValueKind::NullablePresent(value)))
    }

    /// Returns what a construction has so far.
    pub(super) fn evaluate_parts_builder(
        &mut self,
        operands: &[CheckedTemplateNodeId],
        ty: TypeId,
    ) -> Result<ConstantValueId, TemplateEvaluationFailure> {
        let values = match self.evaluate_nodes(operands)?[..] {
            [] => Vec::new(),
            [builder, value] => {
                let mut built = self.built_parts(builder).to_vec();

                built.push(value);

                built
            }
            _ => panic!("a builder of parts has a builder and a value, or nothing: {operands:?}"),
        };

        Ok(self.intern_value(ty, ConstantValueKind::Tuple(values.into())))
    }

    /// Returns the value with the parts that a construction has.
    pub(super) fn evaluate_from_parts(
        &mut self,
        builder: CheckedTemplateNodeId,
        ty: TypeId,
    ) -> Result<ConstantValueId, TemplateEvaluationFailure> {
        let builder = self.evaluate_node(builder)?;
        let values = self.built_parts(builder);

        let parts = self
            .parts
            .as_ref()
            .expect("a construction from parts follows its loop over them");

        let variant = self.union_variant(parts.whole);

        // A part that the loop can't reach already ended the evaluation there.
        let steps = parts
            .parts
            .iter()
            .filter(|part| part.variant == variant)
            .map(|part| part.step.expect("a loop only goes on after a part that it reaches"));

        let steps = steps.zip(values.iter().copied());

        let kind = match variant {
            Some(variant) => {
                let fields = steps.map(|(step, value)| match step {
                    ConstantPlaceStep::UnionPayloadField(field) => (field, value),
                    step => panic!("a part of a variant is a payload field, not {step:?}"),
                });

                ConstantValueKind::Union { variant, fields: fields.collect() }
            }
            None => ConstantValueKind::product(steps.map(|(step, value)| match step {
                ConstantPlaceStep::StructField(field) => (field, value),
                step => panic!("a part of a struct is a field, not {step:?}"),
            })),
        };

        Ok(self.intern_value(ty, kind))
    }

    /// Returns the values for the parts that a builder has.
    fn built_parts(&self, builder: ConstantValueId) -> &[ConstantValueId] {
        match self.context.semantic_values().constant_value_data(builder).kind() {
            ConstantValueKind::Tuple(values) => values,
            kind => panic!("a builder of parts holds their values, not {kind:?}"),
        }
    }

    fn union_variant(&self, value: ConstantValueId) -> Option<UnionVariantSymbolId> {
        match self.context.semantic_values().constant_value_data(value).kind() {
            ConstantValueKind::Union { variant, .. } => Some(*variant),
            _ => None,
        }
    }

    /// Returns the type of a shared borrow of a value, and the same with `none`.
    fn nullable_borrow(&self, target: TypeId) -> (TypeId, TypeId) {
        let values = self.context.semantic_values();

        let intern = |ty| {
            values
                .intern_type(ty)
                .expect("the type of a part belongs to the store of the evaluation")
        };

        let borrow = intern(TypeData::Borrow { kind: BorrowKind::Shared, target });

        (borrow, intern(TypeData::Nullable(borrow)))
    }
}
