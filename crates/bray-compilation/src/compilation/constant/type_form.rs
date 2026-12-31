use std::cmp::Ordering;

use bray_bound_tree::StorageProjection;
use bray_checker::{ConstantCallRequest, ConstantCallTarget, ConstantEvaluationLimits, EvaluatedConstantCall};
use bray_compiler_known::RepresentationRole;
use bray_diagnostics::{DiagnosticBag, DiagnosticResult};
use bray_symbols::{
    AnySymbolId, CallableInstanceData, ConstantValueData, ConstantValueId, ConstantValueKind, DeclaredStorageShape,
    GenericSubstitutionId, NamedTypeSymbolId, TypeData, TypeId,
};

use super::super::Compilation;
use super::super::foreign::compiler_known_representation;
use crate::fact::{CancellationToken, FactQueryError};

impl Compilation {
    /// Evaluates a built-in comparison of a type form on constant operands. It compares the parts from left to right
    /// through their own constant comparisons and stops at the first pair that decides the result, as the comparison
    /// does at run time.
    pub(super) fn type_form_constant_call(
        &self,
        callable: CallableInstanceData,
        arguments: &[ConstantValueId],
        result_type: TypeId,
        limits: ConstantEvaluationLimits,
        cancellation: &CancellationToken,
    ) -> Result<DiagnosticResult<Option<EvaluatedConstantCall>>, FactQueryError> {
        let binding_context = self.binding_context(cancellation)?;

        let parts = self
            .type_form_parts(&binding_context, callable)?
            .expect("a type form comparison has parts");

        let (parts, mut diagnostics) = parts.into_parts();

        let Some(calls) = parts
            .iter()
            .map(|part| self.part_call(&binding_context, *part))
            .collect::<Result<Option<Vec<_>>, _>>()?
        else {
            return Ok(DiagnosticResult::new(None, diagnostics));
        };

        let values = self.semantic_value_store()?;

        let &[left, right] = arguments else {
            panic!("a type form comparison has two operands, not {arguments:?}");
        };

        // A borrow has its target as its one part.
        let borrow = match (parts.as_slice(), values.type_data(values.constant_value_data(left).ty())) {
            ([part], TypeData::Borrow { target, .. }) => *target == part.requirement.subject(),
            _ => false,
        };

        let pairs = if borrow {
            let [left, right] = [left, right].map(|operand| match values.constant_value_data(operand).kind() {
                ConstantValueKind::Borrowed(target) => *target,
                _ => operand,
            });

            Some((vec![(0, left, right)], Ordering::Equal))
        } else {
            let [left, right] = [left, right].map(|operand| values.observed_constant_value(operand));

            match values.type_data(values.constant_value_data(left).ty()) {
                TypeData::Named { definition, substitution } => {
                    self.constant_field_pairs(*definition, *substitution, left, right, cancellation)?
                }
                _ => constant_pairs(values, left, right),
            }
        };

        let Some((pairs, rest)) = pairs else {
            return Ok(DiagnosticResult::new(None, diagnostics));
        };

        // `compare` returns `Ordering?`, or `Ordering` when every part has a total order.
        let compare = !matches!(
            values.type_data(result_type),
            TypeData::Named { definition, .. }
                if compiler_known_representation(self, *definition) == Some(RepresentationRole::ScalarBool)
        );

        // Two values that differ in their shape, such as an absent and a present value, are unequal at once.
        if !compare && rest != Ordering::Equal {
            return self.decided(Decision::Boolean(false), result_type, diagnostics);
        }

        for (position, left, right) in pairs {
            let (fulfillment, witness) = calls[position];

            let request = ConstantCallRequest::new(
                ConstantCallTarget::Declaration(fulfillment),
                Some(witness),
                [left, right],
                result_type,
                limits,
            );

            let result = self.constant_call_with_cancellation(&request, cancellation)?;

            diagnostics.add_range(result.diagnostics().iter().cloned());

            let Some(evaluated) = result.value() else {
                return Ok(DiagnosticResult::new(None, diagnostics));
            };

            let value = evaluated.value();

            let result = match values.constant_value_data(value).kind() {
                ConstantValueKind::NullablePresent(ordering) => *ordering,
                _ => value,
            };

            let decides = match values.constant_value_data(result).kind() {
                ConstantValueKind::Boolean(equal) => !equal,
                ConstantValueKind::Union { variant, .. } => *variant != self.ordering_representation().equal_variant(),
                // What went wrong in the comparison of a part is reported there.
                ConstantValueKind::NullableAbsent | ConstantValueKind::Error => true,
                kind => panic!("a part comparison returns `bool`, `Ordering` or `Ordering?`, not {kind:?}"),
            };

            if decides {
                return self.decided(Decision::Value(value), result_type, diagnostics);
            }
        }

        let decision = if compare {
            Decision::Ordering(rest)
        } else {
            Decision::Boolean(true)
        };

        self.decided(decision, result_type, diagnostics)
    }

    /// The pairs of fields that a comparison of two constant values of a struct or a union compares in order, each with
    /// the position of its part, and how the values compare once all those pairs are equal. Returns nothing when the
    /// values don't show all their fields.
    fn constant_field_pairs(
        &self,
        definition: NamedTypeSymbolId,
        substitution: GenericSubstitutionId,
        left: ConstantValueId,
        right: ConstantValueId,
        cancellation: &CancellationToken,
    ) -> Result<Option<(Vec<PartPair>, Ordering)>, FactQueryError> {
        let values = self.semantic_value_store()?;

        let [left, right] = [left, right].map(|value| match values.constant_value_data(value).kind() {
            ConstantValueKind::Product(fields) => Some((
                None,
                fields
                    .iter()
                    .map(|(field, value)| (AnySymbolId::from(*field), *value))
                    .collect::<Vec<_>>(),
            )),
            ConstantValueKind::Union { variant, fields } => Some((
                Some(*variant),
                fields
                    .iter()
                    .map(|(field, value)| (AnySymbolId::from(*field), *value))
                    .collect(),
            )),
            _ => None,
        });

        let (Some((left_variant, left)), Some((right_variant, right))) = (left, right) else {
            return Ok(None);
        };

        if left_variant != right_variant {
            let representation = self.declared_type_representation_with_cancellation(definition, cancellation)?;

            let DeclaredStorageShape::Union(variants) = representation.value().storage() else {
                panic!("a value with a variant belongs to a union: {definition:?}");
            };

            let position = |variant| variants.iter().position(|declared| Some(declared.variant()) == variant);

            return Ok(Some((Vec::new(), position(left_variant).cmp(&position(right_variant)))));
        }

        let Some(parts) = self.type_fields(definition, substitution, cancellation)? else {
            return Ok(None);
        };

        let value_of = |fields: &[(AnySymbolId, ConstantValueId)], field| {
            fields.iter().find(|(named, _)| *named == field).map(|(_, value)| *value)
        };

        let mut pairs = Vec::new();

        for (position, part) in parts.iter().enumerate() {
            // The other variants have fields too.
            if let StorageProjection::ActiveUnionPayloadField { variant, .. } = part.selector
                && Some(variant) != left_variant
            {
                continue;
            }

            let Some(field) = part.field else {
                return Ok(None);
            };

            let (Some(left), Some(right)) = (value_of(&left, field), value_of(&right, field)) else {
                return Ok(None);
            };

            pairs.push((position, left, right));
        }

        Ok(Some((pairs, Ordering::Equal)))
    }

    fn decided(
        &self,
        decision: Decision,
        result_type: TypeId,
        diagnostics: DiagnosticBag,
    ) -> Result<DiagnosticResult<Option<EvaluatedConstantCall>>, FactQueryError> {
        let values = self.semantic_value_store()?;

        let value = match decision {
            Decision::Value(value) => value,
            Decision::Boolean(holds) => values
                .intern_constant_value(ConstantValueData::new(result_type, ConstantValueKind::Boolean(holds)))
                .map_err(FactQueryError::SemanticValueStore)?,
            Decision::Ordering(ordering) => {
                let nullable = match values.type_data(result_type) {
                    TypeData::Nullable(ordering_type) => Some(*ordering_type),
                    _ => None,
                };

                let representation = self.ordering_representation();

                let variant = match ordering {
                    Ordering::Less => representation.less_variant(),
                    Ordering::Equal => representation.equal_variant(),
                    Ordering::Greater => representation.greater_variant(),
                };

                let ordering = values
                    .intern_constant_value(ConstantValueData::new(
                        nullable.unwrap_or(result_type),
                        ConstantValueKind::Union { variant, fields: Default::default() },
                    ))
                    .map_err(FactQueryError::SemanticValueStore)?;

                if nullable.is_some() {
                    values
                        .intern_constant_value(ConstantValueData::new(
                            result_type,
                            ConstantValueKind::NullablePresent(ordering),
                        ))
                        .map_err(FactQueryError::SemanticValueStore)?
                } else {
                    ordering
                }
            }
        };

        Ok(DiagnosticResult::new(
            Some(EvaluatedConstantCall::new(value, Default::default())),
            diagnostics,
        ))
    }

    fn ordering_representation(&self) -> bray_symbols::CompilerKnownOrderingRepresentation {
        self.available_compiler_known_symbols()
            .ordering_representation()
            .expect("a comparison has the built-in `Ordering`")
    }
}

/// What a type form comparison returns without comparing another pair of parts.
enum Decision {
    /// What the comparison of a pair of parts returned.
    Value(ConstantValueId),
    /// The result of `equals`.
    Boolean(bool),
    /// The order of two values whose compared parts are all equal.
    Ordering(Ordering),
}

/// Two values of one part, with the position of the part whose comparison compares them.
type PartPair = (usize, ConstantValueId, ConstantValueId);

/// The pairs of parts that a comparison of two constant values of a nullable type, a tuple, an array or a slice
/// compares in order, each with the position of its part, and how the values compare once all those pairs are equal.
/// Returns nothing when the values don't have one of those shapes.
fn constant_pairs(
    values: &bray_symbols::SemanticValueStore,
    left: ConstantValueId,
    right: ConstantValueId,
) -> Option<(Vec<PartPair>, Ordering)> {
    use ConstantValueKind::{Array, NullableAbsent, NullablePresent, Tuple};

    let pairs = match (
        values.constant_value_data(left).kind(),
        values.constant_value_data(right).kind(),
    ) {
        (NullableAbsent, NullableAbsent) => (Vec::new(), Ordering::Equal),
        (NullableAbsent, NullablePresent(_)) => (Vec::new(), Ordering::Less),
        (NullablePresent(_), NullableAbsent) => (Vec::new(), Ordering::Greater),
        (NullablePresent(left), NullablePresent(right)) => (vec![(0, *left, *right)], Ordering::Equal),
        (Tuple(left), Tuple(right)) => (
            left.iter()
                .zip(right.iter())
                .enumerate()
                .map(|(position, (left, right))| (position, *left, *right))
                .collect(),
            Ordering::Equal,
        ),
        (Array(left), Array(right)) => (
            left.iter(values)
                .zip(right.iter(values))
                .map(|(left, right)| (0, left, right))
                .collect(),
            left.len().cmp(&right.len()),
        ),
        _ => return None,
    };

    Some(pairs)
}
