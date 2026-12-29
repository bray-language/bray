use std::collections::BTreeSet;

use bray_bound_tree::{
    BoundExpression, BoundExpressionId, BoundLiteralKind, BoundOperator, BoundStructuredExpressionKind,
};
use bray_compiler_known::{NumericRepresentationKind, RepresentationRole};
use bray_symbols::{NamedTypeSymbolId, TypeData, TypeId};

use crate::{CheckerRequestContext, CheckerUnitView};

use crate::representation::{available_representation_type, is_scalar, representation_type, type_representation};
use crate::typing::expression::is_boolean_result_operator;

use super::constraints::contained_type;
use super::context::{InferenceTypeId, TypeInferenceContext, TypeSite};
use super::dependencies::{ExpressionTypeDependencies, numeric_kind};
use super::values::{given_values, part_values};
use super::variables::NodeVariables;

pub(super) fn numeric_literal_accepts_type<C>(
    request: CheckerUnitView<'_, C>,
    expression: BoundExpressionId,
    ty: TypeId,
) -> bool
where
    C: CheckerRequestContext + ?Sized,
{
    let literal = match request.view().expression(expression) {
        Some(BoundExpression::Literal(literal)) => literal,
        // An array literal adapts like its elements under an expected array type.
        Some(BoundExpression::Structured(array)) if array.kind() == BoundStructuredExpressionKind::Array => {
            let TypeData::Array { element, length } = request.semantic_values().type_data(ty) else {
                return false;
            };

            return *length == super::array::array_length(request, array.operands().len())
                && array
                    .operands()
                    .iter()
                    .all(|operand| numeric_literal_accepts_type(request, *operand, *element));
        }
        _ => return false,
    };

    literal_numeric_kind(literal.kind()).is_some_and(|kind| numeric_kind(request, ty) == Some(kind))
}

/// Whether an expression of numeric literals, such as `-1`, can have a type.
pub(crate) fn numeric_literals_accept_type<C>(
    request: CheckerUnitView<'_, C>,
    expression: BoundExpressionId,
    ty: TypeId,
) -> bool
where
    C: CheckerRequestContext + ?Sized,
{
    contextual_numeric_kind(request, expression).is_some_and(|kind| numeric_kind(request, ty) == Some(kind))
}

/// Returns the kind of number that an expression of numeric literals forms, which its context gives a type.
pub(crate) fn contextual_numeric_kind<C>(
    request: CheckerUnitView<'_, C>,
    expression: BoundExpressionId,
) -> Option<NumericRepresentationKind>
where
    C: CheckerRequestContext + ?Sized,
{
    match request.view().expression(expression)? {
        BoundExpression::Literal(literal) => literal_numeric_kind(literal.kind()),
        BoundExpression::Unary(unary)
            if matches!(
                unary.operator(),
                BoundOperator::Add | BoundOperator::Subtract | BoundOperator::BitwiseNot
            ) =>
        {
            given_numeric_kind(request, *unary.operands().first()?)
        }
        BoundExpression::Binary(binary) if !is_boolean_result_operator(binary.operator()) => {
            let mut kinds = binary.operands().iter().map(|operand| given_numeric_kind(request, *operand));

            let first = kinds.next()??;

            // A real and an imaginary part form a complex number.
            kinds.try_fold(first, |kind, other| {
                Some(if other? == kind {
                    kind
                } else {
                    NumericRepresentationKind::Complex
                })
            })
        }
        _ => None,
    }
}

/// Whether an operation on numeric literals has one type for its operands and its result, such as `-1` or `1 + 2`.
pub(crate) fn is_literal_operation<C>(request: CheckerUnitView<'_, C>, expression: BoundExpressionId) -> bool
where
    C: CheckerRequestContext + ?Sized,
{
    let kind = contextual_numeric_kind(request, expression);

    kind.is_some()
        && request
            .view()
            .expression(expression)
            .expect("a checked expression is committed")
            .child_expressions()
            .all(|operand| given_numeric_kind(request, operand) == kind)
}

/// Returns the kind of number that each value of an expression forms, such as each number that an `if` gives.
fn given_numeric_kind<C>(
    request: CheckerUnitView<'_, C>,
    expression: BoundExpressionId,
) -> Option<NumericRepresentationKind>
where
    C: CheckerRequestContext + ?Sized,
{
    let mut kinds = given_values(request.view(), expression)
        .into_iter()
        .map(|value| contextual_numeric_kind(request, value));

    let first = kinds.next()??;

    kinds.all(|kind| kind == Some(first)).then_some(first)
}

/// Returns the types that an expression of numeric literals can get, or nothing for another expression.
///
/// The first one is the type that it has where nothing expects another one.
pub fn numeric_literal_types<C>(request: CheckerUnitView<'_, C>, expression: BoundExpressionId) -> Vec<TypeId>
where
    C: CheckerRequestContext + ?Sized,
{
    let Some(kind) = contextual_numeric_kind(request, expression) else {
        return Vec::new();
    };

    let default = match kind {
        NumericRepresentationKind::Integer => RepresentationRole::ScalarI32,
        NumericRepresentationKind::Real => RepresentationRole::ScalarR64,
        NumericRepresentationKind::Complex => RepresentationRole::ScalarC128,
    };

    let others = RepresentationRole::ALL
        .iter()
        .copied()
        .filter(|role| *role != default && role.numeric_kind() == Some(kind));

    std::iter::once(default)
        .chain(others)
        .filter_map(|role| available_representation_type(request.context(), role))
        .collect()
}

/// Whether an argument is made of numeric literals that can't get the type of the parameter.
pub(crate) fn numeric_literal_rejects_type<C>(
    request: CheckerUnitView<'_, C>,
    expression: BoundExpressionId,
    ty: TypeId,
) -> bool
where
    C: CheckerRequestContext + ?Sized,
{
    let ty = match request.semantic_values().type_data(ty) {
        TypeData::Nullable(contained) => *contained,
        _ => ty,
    };

    contextual_numeric_kind(request, expression).is_some_and(|kind| numeric_kind(request, ty) != Some(kind))
}

const fn literal_numeric_kind(literal: BoundLiteralKind) -> Option<NumericRepresentationKind> {
    match literal {
        BoundLiteralKind::Integer => Some(NumericRepresentationKind::Integer),
        BoundLiteralKind::Real => Some(NumericRepresentationKind::Real),
        BoundLiteralKind::Imaginary => Some(NumericRepresentationKind::Complex),
        BoundLiteralKind::Boolean
        | BoundLiteralKind::Character
        | BoundLiteralKind::String
        | BoundLiteralKind::ByteString
        | BoundLiteralKind::TemplateText { .. } => None,
    }
}

/// Whether `{}` constructs a value of a type.
pub(crate) fn empty_braces_accept_type<C>(
    request: CheckerUnitView<'_, C>,
    expression: BoundExpressionId,
    ty: TypeId,
) -> bool
where
    C: CheckerRequestContext + ?Sized,
{
    let ty = match request.semantic_values().type_data(ty) {
        TypeData::Nullable(contained) => *contained,
        _ => ty,
    };

    is_empty_braces(request, expression)
        && matches!(
            request.semantic_values().type_data(ty),
            TypeData::Named { definition: NamedTypeSymbolId::Struct(_), .. }
        )
        && !type_representation(request, ty).is_some_and(is_scalar)
}

/// Whether the type that an expression has by itself, or a part of it, is only the default of literals, which its context
/// can replace.
pub(crate) fn has_default_type<C>(request: CheckerUnitView<'_, C>, expression: BoundExpressionId) -> bool
where
    C: CheckerRequestContext + ?Sized,
{
    given_values(request.view(), expression).into_iter().any(|value| {
        contextual_numeric_kind(request, value).is_some()
            || is_empty_braces(request, value)
            || part_values(request.view(), value)
                .into_iter()
                .any(|part| has_default_type(request, part))
    })
}

pub(super) fn is_empty_braces<C>(request: CheckerUnitView<'_, C>, expression: BoundExpressionId) -> bool
where
    C: CheckerRequestContext + ?Sized,
{
    matches!(
        request.view().expression(expression),
        Some(BoundExpression::StructConstruction(construction))
            if construction.head().is_none() && construction.fields().is_empty()
    )
}

/// The expressions of a check whose types their contexts decide, or a default when nothing expects a type for them.
#[derive(Default)]
pub(super) struct AdaptableLiterals {
    complex: Vec<ComplexLiteral>,
    simple: Vec<SimpleLiteral>,
}

/// A real and an imaginary literal that form one number.
struct ComplexLiteral {
    expression: BoundExpressionId,
    result: InferenceTypeId,
    components: [InferenceTypeId; 2],
}

struct SimpleLiteral {
    expression: BoundExpressionId,
    variable: InferenceTypeId,
    /// The kind of a numeric literal. Empty braces have none.
    kind: Option<NumericRepresentationKind>,
}

impl AdaptableLiterals {
    pub(super) fn collect<C>(request: CheckerUnitView<'_, C>, variables: &NodeVariables<BoundExpressionId>) -> Self
    where
        C: CheckerRequestContext + ?Sized,
    {
        let mut literals = Self::default();

        for (expression, variable) in variables.iter() {
            let kind = match request.view().expression(expression) {
                Some(BoundExpression::Literal(literal)) => literal_numeric_kind(literal.kind()),
                _ => None,
            };

            if kind.is_some() || is_empty_braces(request, expression) {
                literals.simple.push(SimpleLiteral { expression, variable, kind });
            } else if let Some(components) = request.view().complex_literal_components(expression) {
                let components = components.map(|component| {
                    variables
                        .get(component)
                        .expect("a check of a complex literal includes its components")
                });

                literals
                    .complex
                    .push(ComplexLiteral { expression, result: variable, components });
            }
        }

        literals
    }

    /// Gives each literal the type that its context expects.
    pub(super) fn adapt<C>(&self, request: CheckerUnitView<'_, C>, inference: &mut TypeInferenceContext)
    where
        C: CheckerRequestContext + ?Sized,
    {
        // The default type of a literal gives way when a call that chose its candidate by that type expects another.
        for literal in &self.complex {
            let evidence = inference.sourced_evidence(literal.result);

            let expected = inference
                .unique_matching_expectation(literal.result, |ty| complex_component_type(request, ty).is_some())
                .map(|expected| expected.ty);

            let ty = match evidence {
                Some(evidence) if evidence.site != TypeSite::Expression(literal.expression) => Some(evidence.ty),
                evidence => expected.or(evidence.map(|evidence| evidence.ty)),
            };

            if let Some(ty) = ty
                && let Some(component) = complex_component_type(request, ty)
            {
                inference.derive_evidence(literal.result, ty, literal.expression);

                for variable in literal.components {
                    inference.derive_evidence(variable, component, literal.expression);
                }
            }
        }

        for literal in &self.simple {
            let has_other_type = inference
                .sourced_evidence(literal.variable)
                .is_some_and(|evidence| evidence.site != TypeSite::Expression(literal.expression));

            if has_other_type {
                continue;
            }

            let expected = inference.unique_matching_expectation(literal.variable, |ty| match literal.kind {
                Some(kind) => numeric_kind(request, ty) == Some(kind),
                None => {
                    empty_braces_accept_type(request, literal.expression, ty) && contained_type(request, ty).is_none()
                }
            });

            if let Some(expected) = expected {
                inference.derive_evidence(literal.variable, expected.ty, literal.expression);
            }
        }
    }

    /// Returns the expressions that still have no type.
    pub(super) fn untyped(&self, inference: &mut TypeInferenceContext) -> BTreeSet<BoundExpressionId> {
        let complex = self.complex.iter().map(|literal| (literal.expression, literal.result));
        let simple = self.simple.iter().map(|literal| (literal.expression, literal.variable));

        complex
            .chain(simple)
            .filter(|(_, variable)| inference.evidence(*variable).is_none())
            .map(|(expression, _)| expression)
            .collect()
    }

    /// Gives some of the literals and empty braces that nothing expects a type for the type that they have by
    /// themselves.
    pub(super) fn apply_defaults(
        &self,
        selected: &BTreeSet<BoundExpressionId>,
        types: &ExpressionTypeDependencies,
        inference: &mut TypeInferenceContext,
    ) {
        for literal in &self.complex {
            if selected.contains(&literal.expression) && inference.evidence(literal.result).is_none() {
                inference.add_evidence(literal.result, types.c128, literal.expression);

                for variable in literal.components {
                    inference.add_evidence(variable, types.r64, literal.expression);
                }
            }
        }

        for literal in &self.simple {
            if selected.contains(&literal.expression) && inference.evidence(literal.variable).is_none() {
                let default = match literal.kind {
                    None => types.unit,
                    Some(NumericRepresentationKind::Integer) => types.i32,
                    Some(NumericRepresentationKind::Real) => types.r64,
                    Some(NumericRepresentationKind::Complex) => types.c128,
                };

                inference.add_evidence(literal.variable, default, literal.expression);
            }
        }
    }
}

fn complex_component_type<C>(request: CheckerUnitView<'_, C>, ty: TypeId) -> Option<TypeId>
where
    C: CheckerRequestContext + ?Sized,
{
    let component = type_representation(request, ty).and_then(RepresentationRole::complex_component)?;

    Some(representation_type(request, component))
}

#[cfg(test)]
mod tests {
    use bray_bound_tree::{
        BoundBinaryExpression, BoundExpression, BoundLiteralKind, BoundOperator, BoundStructuredExpression,
        BoundStructuredExpressionKind, BoundUnit, BoundUnitId,
    };
    use bray_compiler_known::RepresentationRole;
    use bray_diagnostics::{DiagnosticArg, DiagnosticKind, DiagnosticType};
    use bray_symbols::TypeId;

    use super::super::session::{ExpressionTypeSession, SessionProgress};
    use crate::representation::representation_type;
    use crate::test_support::{
        TestCheckerContext, array_type, callable_entry, completed_expression_check, expression_unit,
        literal_expression, nullable_type, push_expression, tuple_type,
    };
    use crate::{CheckerUnitView, ExpressionTypeEvidence, ExpressionTypeExpectation, ExpressionTypeInput};

    #[test]
    fn fixed_literal_categories_have_their_language_defined_types() {
        let kinds = [
            BoundLiteralKind::Boolean,
            BoundLiteralKind::Character,
            BoundLiteralKind::String,
        ];

        let (unit, expressions) = literal_unit(BoundUnitId::new(70), kinds);

        let expected = [
            representation(&unit, RepresentationRole::ScalarBool),
            representation(&unit, RepresentationRole::ScalarChar),
            representation(&unit, RepresentationRole::String),
        ];

        let result = completed_expression_check(&unit, &ExpressionTypeInput::new());

        assert!(result.diagnostics().is_empty());
        assert_expression_types(result.value(), &expressions, &expected);
    }

    #[test]
    fn unconstrained_numeric_literals_use_language_defaults() {
        let kinds = [
            BoundLiteralKind::Integer,
            BoundLiteralKind::Real,
            BoundLiteralKind::Imaginary,
        ];

        let (unit, expressions) = literal_unit(BoundUnitId::new(71), kinds);

        let expected = [
            representation(&unit, RepresentationRole::ScalarI32),
            representation(&unit, RepresentationRole::ScalarR64),
            representation(&unit, RepresentationRole::ScalarC128),
        ];

        let result = completed_expression_check(&unit, &ExpressionTypeInput::new());

        assert!(result.diagnostics().is_empty());
        assert_expression_types(result.value(), &expressions, &expected);
    }

    #[test]
    fn expected_numeric_types_adapt_matching_literal_families() {
        let kinds = [
            BoundLiteralKind::Integer,
            BoundLiteralKind::Real,
            BoundLiteralKind::Imaginary,
        ];

        let (unit, expressions) = literal_unit(BoundUnitId::new(72), kinds);

        let expected = [
            representation(&unit, RepresentationRole::ScalarU64),
            representation(&unit, RepresentationRole::ScalarR32),
            representation(&unit, RepresentationRole::ScalarC64),
        ];

        let expectations = expressions
            .iter()
            .copied()
            .zip(expected)
            .map(|(expression, ty)| ExpressionTypeExpectation::new(expression, ty));

        let input = ExpressionTypeInput::new().with_expectations(expectations);

        let result = completed_expression_check(&unit, &input);

        assert!(result.diagnostics().is_empty());
        assert_expression_types(result.value(), &expressions, &expected);
    }

    #[test]
    fn expected_nullable_numeric_types_adapt_present_literals() {
        let kinds = [
            BoundLiteralKind::Integer,
            BoundLiteralKind::Real,
            BoundLiteralKind::Imaginary,
        ];

        let (unit, expressions) = literal_unit(BoundUnitId::new(81), kinds);

        let expected = [
            representation(&unit, RepresentationRole::ScalarU64),
            representation(&unit, RepresentationRole::ScalarR32),
            representation(&unit, RepresentationRole::ScalarC64),
        ];

        let expectations = expressions
            .iter()
            .copied()
            .zip(expected)
            .map(|(expression, ty)| ExpressionTypeExpectation::new(expression, nullable_type(ty)));

        let input = ExpressionTypeInput::new().with_expectations(expectations);
        let result = completed_expression_check(&unit, &input);

        assert!(result.diagnostics().is_empty());
        assert_expression_types(result.value(), &expressions, &expected);
    }

    #[test]
    fn expected_complex_types_adapt_literal_components() {
        let cases = [
            (
                BoundUnitId::new(76),
                RepresentationRole::ScalarC64,
                RepresentationRole::ScalarR32,
            ),
            (
                BoundUnitId::new(77),
                RepresentationRole::ScalarC128,
                RepresentationRole::ScalarR64,
            ),
        ];

        for (unit, complex_role, component_role) in cases {
            let (unit, expressions) = complex_literal_unit(unit);

            let complex = representation(&unit, complex_role);
            let component = representation(&unit, component_role);

            let input =
                ExpressionTypeInput::new().with_expectations([ExpressionTypeExpectation::new(expressions[2], complex)]);

            let result = completed_expression_check(&unit, &input);

            assert!(result.diagnostics().is_empty());

            assert_expression_types(result.value(), &expressions, &[component, component, complex]);
        }

        let (unit, expressions) = complex_literal_unit(BoundUnitId::new(80));

        let complex = representation(&unit, RepresentationRole::ScalarC64);
        let component = representation(&unit, RepresentationRole::ScalarR32);

        let input = ExpressionTypeInput::new().with_evidence([ExpressionTypeEvidence::new(expressions[2], complex)]);

        let result = completed_expression_check(&unit, &input);

        assert!(result.diagnostics().is_empty());

        assert_expression_types(result.value(), &expressions, &[component, component, complex]);
    }

    #[test]
    fn unconstrained_complex_literals_use_the_complex_default() {
        let (unit, expressions) = complex_literal_unit(BoundUnitId::new(78));

        let component = representation(&unit, RepresentationRole::ScalarR64);
        let complex = representation(&unit, RepresentationRole::ScalarC128);

        let result = completed_expression_check(&unit, &ExpressionTypeInput::new());

        assert!(result.diagnostics().is_empty());

        assert_expression_types(result.value(), &expressions, &[component, component, complex]);
    }

    #[test]
    fn staged_propagation_does_not_commit_numeric_defaults() {
        let (unit, expressions) = literal_unit(BoundUnitId::new(79), [BoundLiteralKind::Integer]);

        let entry = callable_entry(unit.key());
        let context = TestCheckerContext::new(false);

        let request = CheckerUnitView::new(&unit, &entry, &context);

        let SessionProgress::Complete(mut session) = ExpressionTypeSession::begin(request, &[]) else {
            panic!("literal type session must start");
        };

        let SessionProgress::Complete(()) = session.propagate() else {
            panic!("initial propagation must complete");
        };

        assert_eq!(session.expression_type(expressions[0]), None);

        let u64 = representation(&unit, RepresentationRole::ScalarU64);

        session.add_expectation(expressions[0], u64);

        let SessionProgress::Complete(()) = session.propagate() else {
            panic!("contextual propagation must complete");
        };

        assert_eq!(session.expression_type(expressions[0]).map(|result| result.ty()), Some(u64));
    }

    #[test]
    fn aggregate_context_reaches_literals_before_defaults_are_applied() {
        let (unit, expressions) = expression_unit(BoundUnitId::new(73), |tree, origin| {
            let integer = push_expression(tree, literal_expression(origin, BoundLiteralKind::Integer, None));

            let real = push_expression(tree, literal_expression(origin, BoundLiteralKind::Real, None));

            let tuple = push_expression(
                tree,
                BoundExpression::Structured(BoundStructuredExpression::new(
                    origin,
                    BoundStructuredExpressionKind::Tuple,
                    [integer, real],
                    [],
                    [],
                    None,
                    false,
                )),
            );

            vec![integer, real, tuple]
        });

        let integer = representation(&unit, RepresentationRole::ScalarU16);
        let real = representation(&unit, RepresentationRole::ScalarR128);
        let tuple = tuple_type([integer, real]);

        let input =
            ExpressionTypeInput::new().with_expectations([ExpressionTypeExpectation::new(expressions[2], tuple)]);

        let result = completed_expression_check(&unit, &input);

        assert!(result.diagnostics().is_empty());
        assert_expression_types(result.value(), &expressions, &[integer, real, tuple]);
    }

    #[test]
    fn array_context_reaches_literals_before_defaults_are_applied() {
        let (unit, expressions) = expression_unit(BoundUnitId::new(81), |tree, origin| {
            let first = push_expression(tree, literal_expression(origin, BoundLiteralKind::Integer, None));

            let second = push_expression(tree, literal_expression(origin, BoundLiteralKind::Integer, None));

            let array = push_expression(
                tree,
                BoundExpression::Structured(BoundStructuredExpression::new(
                    origin,
                    BoundStructuredExpressionKind::Array,
                    [first, second],
                    [],
                    [],
                    None,
                    false,
                )),
            );

            vec![first, second, array]
        });

        let element = representation(&unit, RepresentationRole::ScalarU8);
        let array = array_type(element, 2);

        let input =
            ExpressionTypeInput::new().with_expectations([ExpressionTypeExpectation::new(expressions[2], array)]);

        let result = completed_expression_check(&unit, &input);

        assert!(result.diagnostics().is_empty());
        assert_expression_types(result.value(), &expressions, &[element, element, array]);
    }

    #[test]
    fn repeated_array_context_reaches_the_value_and_count_literals() {
        let (unit, expressions) = expression_unit(BoundUnitId::new(82), |tree, origin| {
            let value = push_expression(tree, literal_expression(origin, BoundLiteralKind::Integer, None));

            let count = push_expression(tree, literal_expression(origin, BoundLiteralKind::Integer, None));

            let array = push_expression(
                tree,
                BoundExpression::Structured(BoundStructuredExpression::new(
                    origin,
                    BoundStructuredExpressionKind::RepeatedArray,
                    [value, count],
                    [],
                    [],
                    None,
                    false,
                )),
            );

            vec![value, count, array]
        });

        let element = representation(&unit, RepresentationRole::ScalarU8);
        let count = representation(&unit, RepresentationRole::ScalarUsize);
        let array = array_type(element, 2);

        let input =
            ExpressionTypeInput::new().with_expectations([ExpressionTypeExpectation::new(expressions[2], array)]);

        let result = completed_expression_check(&unit, &input);

        assert!(result.diagnostics().is_empty());
        assert_expression_types(result.value(), &expressions, &[element, count, array]);
    }

    #[test]
    fn conflicting_matching_expectations_do_not_select_an_arbitrary_literal_type() {
        let (unit, expressions) = literal_unit(BoundUnitId::new(74), [BoundLiteralKind::Integer]);

        let u16 = representation(&unit, RepresentationRole::ScalarU16);
        let u64 = representation(&unit, RepresentationRole::ScalarU64);
        let default = representation(&unit, RepresentationRole::ScalarI32);

        let input = ExpressionTypeInput::new().with_expectations([
            ExpressionTypeExpectation::new(expressions[0], u16),
            ExpressionTypeExpectation::new(expressions[0], u64),
        ]);

        let result = completed_expression_check(&unit, &input);

        assert_eq!(
            result
                .diagnostics()
                .by_kind(DiagnosticKind::CheckingIncompatibleExpressionType)
                .count(),
            2
        );

        assert_expression_types(result.value(), &expressions, &[default]);
    }

    #[test]
    fn incompatible_expected_categories_do_not_change_literal_defaults() {
        let kinds = [
            BoundLiteralKind::Integer,
            BoundLiteralKind::Real,
            BoundLiteralKind::Imaginary,
        ];

        let (unit, expressions) = literal_unit(BoundUnitId::new(75), kinds);

        let expected = [
            representation(&unit, RepresentationRole::ScalarBool),
            representation(&unit, RepresentationRole::ScalarI64),
            representation(&unit, RepresentationRole::ScalarR64),
        ];

        let defaults = [
            representation(&unit, RepresentationRole::ScalarI32),
            representation(&unit, RepresentationRole::ScalarR64),
            representation(&unit, RepresentationRole::ScalarC128),
        ];

        let expectations = expressions
            .iter()
            .copied()
            .zip(expected)
            .map(|(expression, ty)| ExpressionTypeExpectation::new(expression, ty));

        let input = ExpressionTypeInput::new().with_expectations(expectations);

        let result = completed_expression_check(&unit, &input);

        let diagnostics = result
            .diagnostics()
            .by_kind(DiagnosticKind::CheckingIncompatibleExpressionType)
            .collect::<Vec<_>>();

        assert_eq!(diagnostics.len(), 3);

        assert_eq!(
            diagnostics[0].args(),
            &[
                DiagnosticArg::expected_type(DiagnosticType::Boolean),
                DiagnosticArg::actual_type(DiagnosticType::I32),
            ]
        );

        assert_eq!(
            diagnostics[1].args(),
            &[
                DiagnosticArg::expected_type(DiagnosticType::I64),
                DiagnosticArg::actual_type(DiagnosticType::R64),
            ]
        );

        assert_eq!(
            diagnostics[2].args(),
            &[
                DiagnosticArg::expected_type(DiagnosticType::R64),
                DiagnosticArg::actual_type(DiagnosticType::C128),
            ]
        );

        assert_expression_types(result.value(), &expressions, &defaults);
    }

    fn literal_unit(
        unit: BoundUnitId,
        kinds: impl IntoIterator<Item = BoundLiteralKind>,
    ) -> (BoundUnit, Vec<bray_bound_tree::BoundExpressionId>) {
        let kinds = kinds.into_iter().collect::<Vec<_>>();

        expression_unit(unit, |tree, origin| {
            kinds
                .into_iter()
                .map(|kind| push_expression(tree, literal_expression(origin, kind, None)))
                .collect()
        })
    }

    fn complex_literal_unit(unit: BoundUnitId) -> (BoundUnit, Vec<bray_bound_tree::BoundExpressionId>) {
        expression_unit(unit, |tree, origin| {
            let real = push_expression(tree, literal_expression(origin, BoundLiteralKind::Real, None));

            let imaginary = push_expression(tree, literal_expression(origin, BoundLiteralKind::Imaginary, None));

            let complex = push_expression(
                tree,
                BoundExpression::Binary(BoundBinaryExpression::new(
                    origin,
                    BoundOperator::Add,
                    [real, imaginary],
                    None,
                    false,
                )),
            );

            vec![real, imaginary, complex]
        })
    }

    fn representation(unit: &BoundUnit, role: RepresentationRole) -> TypeId {
        let entry = callable_entry(unit.key());
        let context = TestCheckerContext::new(false);

        let request = CheckerUnitView::new(unit, &entry, &context);

        representation_type(request, role)
    }

    fn assert_expression_types(
        types: &bray_bound_tree::CheckedExpressionTypes,
        expressions: &[bray_bound_tree::BoundExpressionId],
        expected: &[TypeId],
    ) {
        let actual = expressions
            .iter()
            .map(|expression| types.expression(*expression).map(|result| result.ty()))
            .collect::<Vec<_>>();

        let expected = expected.iter().copied().map(Some).collect::<Vec<_>>();

        assert_eq!(actual, expected);
    }
}
