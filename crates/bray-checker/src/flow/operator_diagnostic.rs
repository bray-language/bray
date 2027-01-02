use std::sync::Arc;

use bray_bound_tree::{
    BoundExpression, BoundExpressionId, BoundOperator, BoundReferenceTarget, CheckedExpressionSemantics,
};
use bray_declarations::SyntaxAnchor;
use bray_diagnostics::{DiagnosticCondition, DiagnosticConstantOperation, DiagnosticName};
use bray_symbols::{AnySymbolId, ConstantValueData, ConstantValueKind, SymbolName, SymbolOrdinal, TypeData, TypeId};
use num_bigint::BigInt;

use crate::constant::{from_big_integer, to_big_integer};
use crate::diagnostic::expression_snippet;
use crate::execution_guarantees::{ValueName, decode_references};
use crate::portable_condition::condition_over;
use crate::typing::selection::{integer_operand_limits, integer_operator_requirements};
use crate::{
    CheckerQueryResult, CheckerRequestContext, CheckerUnitView, ExecutionCondition, ExecutionConditionKind,
    execution_condition_follows,
};

/// Why the conditions of a checked operator are always available.
const INTERNED: &str = "the requirements of a checked operator belong to its semantic store";

/// Returns what the integer operator at `source` requires, as a contract of the declaration around it could state it.
/// What already holds for every value of the operands is left out.
///
/// There is no such condition when an operand is something else than an input of the declaration or a literal.
///
/// # Panics
///
/// Panics when the semantics don't belong to the unit.
pub fn operator_requirement<C: CheckerRequestContext + ?Sized>(
    request: CheckerUnitView<'_, C>,
    semantics: &CheckedExpressionSemantics,
    source: SyntaxAnchor,
) -> CheckerQueryResult<Option<DiagnosticCondition>, C::UpstreamError> {
    let operation = request.unit().tree().expressions().find_map(|(id, expression)| {
        let (operator, operands) = match expression {
            BoundExpression::Unary(operation) => (operation.operator(), operation.operands()),
            BoundExpression::Binary(operation) => (operation.operator(), operation.operands()),
            _ => return None,
        };

        (expression.origin().source_anchor() == source).then_some((id, operator, operands))
    });

    let Some((id, operator, operands)) = operation else {
        return Ok(None);
    };

    let mut names = Vec::with_capacity(operands.len());
    let mut inputs = Vec::with_capacity(operands.len());
    let mut reads_input = false;

    for (position, operand) in (0..).zip(operands) {
        if let Some(value) = literal(request, semantics, *operand) {
            names.push(DiagnosticCondition::Source(expression_snippet(request, *operand)));
            inputs.push(ExecutionConditionKind::Literal(Arc::new(value)));
        } else if let Some(name) = input_name(request, *operand)? {
            names.push(DiagnosticCondition::Named(vec![name]));
            inputs.push(ExecutionConditionKind::Input(ValueName::argument(SymbolOrdinal::new(position))));
            reads_input = true;
        } else {
            return Ok(None);
        }
    }

    // Without an input, no caller can change the result.
    if !reads_input {
        return Ok(None);
    }

    let inputs = inputs.into_iter().map(ExecutionCondition::new).collect::<Vec<_>>();

    let Some(ty) = operands
        .first()
        .and_then(|operand| semantics.types().expression(*operand))
        .map(|ty| ty.ty())
    else {
        return Ok(None);
    };

    let context = request.context();
    let values = request.semantic_values();

    let count = u32::try_from(inputs.len()).expect("an operator has few operands");

    let Some(limits) = integer_operand_limits(context, ty, count).expect(INTERNED) else {
        return Ok(None);
    };

    // Only a subtraction gives a negative number when the type of the operands has none.
    let never_negative = limits.minimum == BigInt::ZERO && operator != BoundOperator::Subtract;

    let assumptions = limits
        .terms
        .iter()
        .map(|limit| decode_references(values, *limit, &inputs))
        .collect::<Result<Vec<_>, _>>()
        .expect(INTERNED);

    let described = Described {
        operation: DiagnosticCondition::Source(expression_snippet(request, id)),
        limits: [(limits.minimum, "MIN"), (limits.maximum, "MAX")]
            .into_iter()
            .filter(|(limit, _)| *limit != BigInt::ZERO)
            .filter_map(|(limit, name)| Some((limit.to_string(), limit_name(request, ty, name)?)))
            .collect(),
    };

    let mut open = Vec::new();

    let requirements = integer_operator_requirements(context, operator, inputs.len() == 1, ty).expect(INTERNED);

    for (requirement, _) in requirements {
        let condition = decode_references(values, requirement, &inputs).expect(INTERNED);

        if !execution_condition_follows(&condition, &assumptions) {
            let condition = condition_over(context, requirement, &names)?;

            if !(never_negative && is_not_negative(&condition)) {
                open.push(described.apply(condition));
            }
        }
    }

    Ok(open.into_iter().reduce(|left, right| DiagnosticCondition::Operation {
        operation: DiagnosticConstantOperation::LogicalAnd,
        operands: vec![left, right],
    }))
}

/// How a requirement is written in the source.
struct Described {
    /// The operation itself.
    operation: DiagnosticCondition,
    /// The limits of the type of the operands, each with its value.
    limits: Vec<(String, DiagnosticCondition)>,
}

impl Described {
    fn apply(&self, condition: DiagnosticCondition) -> DiagnosticCondition {
        match condition {
            DiagnosticCondition::Operation { operation, operands } if is_condition(operation) => {
                DiagnosticCondition::Operation {
                    operation,
                    operands: operands.into_iter().map(|operand| self.apply(operand)).collect(),
                }
            }
            DiagnosticCondition::Operation { .. } => self.operation.clone(),
            DiagnosticCondition::Literal(value) => self
                .limits
                .iter()
                .find(|(limit, _)| *limit == value.to_string())
                .map_or(DiagnosticCondition::Literal(value), |(_, name)| name.clone()),
            condition => condition,
        }
    }
}

/// Whether a condition asks for no more than a number that isn't negative.
fn is_not_negative(condition: &DiagnosticCondition) -> bool {
    matches!(
        condition,
        DiagnosticCondition::Operation { operation: DiagnosticConstantOperation::GreaterEqual, operands }
            if matches!(&operands[1], DiagnosticCondition::Literal(limit) if limit.to_string() == "0")
    )
}

/// Whether an operation compares or combines values instead of calculating a number.
const fn is_condition(operation: DiagnosticConstantOperation) -> bool {
    matches!(
        operation,
        DiagnosticConstantOperation::LogicalAnd
            | DiagnosticConstantOperation::LogicalOr
            | DiagnosticConstantOperation::Equal
            | DiagnosticConstantOperation::NotEqual
            | DiagnosticConstantOperation::Less
            | DiagnosticConstantOperation::LessEqual
            | DiagnosticConstantOperation::Greater
            | DiagnosticConstantOperation::GreaterEqual
    )
}

/// Returns the value of an integer literal, also of one with a sign.
fn literal<C: CheckerRequestContext + ?Sized>(
    request: CheckerUnitView<'_, C>,
    semantics: &CheckedExpressionSemantics,
    expression: BoundExpressionId,
) -> Option<ConstantValueData> {
    if let Some(BoundExpression::Unary(operation)) = request.view().expression(expression)
        && operation.operator() == BoundOperator::Subtract
        && let [operand] = operation.operands()
    {
        let value = literal(request, semantics, *operand)?;

        let ConstantValueKind::Integer(number) = value.kind() else {
            return None;
        };

        let negated = from_big_integer(-to_big_integer(number));

        return Some(ConstantValueData::new(value.ty(), ConstantValueKind::Integer(negated)));
    }

    let literal = semantics
        .literals()
        .entries()
        .iter()
        .find(|literal| literal.expression() == expression)?;

    let value = request.semantic_values().constant_value_data(literal.value());

    // The literals of a unit are shared, so the diagnostic needs a copy.
    matches!(value.kind(), ConstantValueKind::Integer(_)).then(|| value.clone())
}

/// Returns the name of the input that an expression reads.
fn input_name<C: CheckerRequestContext + ?Sized>(
    request: CheckerUnitView<'_, C>,
    expression: BoundExpressionId,
) -> CheckerQueryResult<Option<DiagnosticName>, C::UpstreamError> {
    let Some(BoundExpression::Name(name)) = request.view().expression(expression) else {
        return Ok(None);
    };

    Ok(match name.target() {
        BoundReferenceTarget::Surface(AnySymbolId::ReceiverParameter(_)) => {
            Some(DiagnosticName::keyword(bray_syntax::SyntaxKind::SelfValueKeyword))
        }
        BoundReferenceTarget::Surface(symbol @ AnySymbolId::CallableParameter(_)) => {
            request.member_name(symbol)?.as_ref().map(DiagnosticName::of)
        }
        _ => None,
    })
}

/// Returns a limit of an integer type as the source names it, such as `i32.MAX`.
fn limit_name<C: CheckerRequestContext + ?Sized>(
    request: CheckerUnitView<'_, C>,
    ty: TypeId,
    limit: &str,
) -> Option<DiagnosticCondition> {
    let TypeData::Named { definition, .. } = request.semantic_values().type_data(ty) else {
        return None;
    };

    let name = request.member_name(definition.into_any()).ok()??;
    let limit = SymbolName::try_new(limit).expect("a limit has a name");

    Some(DiagnosticCondition::Named(vec![
        DiagnosticName::of(&name),
        DiagnosticName::of(&limit),
    ]))
}
