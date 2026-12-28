use std::collections::{BTreeMap, BTreeSet};

use bray_bound_tree::{BoundExpression, BoundExpressionId, BoundStructuredExpressionKind, CheckedExpressionTypes};
use bray_compiler_known::RepresentationRole;
use bray_symbols::{
    CheckedConstraintKind, GenericArgument, GenericConstraintsQuery, GenericParameterSymbolId, GenericSubstitutionData,
    GenericSubstitutionId, SemanticReference, SymbolQueryRequest, TypeData, TypeId,
};

use super::super::generic_inference::{argument_parameters, selected_call_generic_arguments};
use crate::typing::inference::{
    array_length, contextual_numeric_kind, element_values, given_values, is_absence, is_never,
    numeric_literal_rejects_type,
};
use crate::{
    CallableCandidate, CheckerQueryResult, CheckerRequestContext, CheckerSemanticQueryProvider, CheckerUnitView,
    TypeNormalizer,
};

/// Returns the types that parts of a call's arguments have to have because the callable states them, while the arguments
/// don't select its generic arguments yet.
///
/// A type equality of the callable, such as `I(Iterable).Element == u64`, says what the numbers in `[1, 2, 3]` are when
/// `I` is the type of that argument. With several candidates, those that the arguments can fit have to agree.
pub(super) fn stated_arguments<C>(
    request: CheckerUnitView<'_, C>,
    types: &CheckedExpressionTypes,
    call: BoundExpressionId,
    candidates: &[(CallableCandidate, Vec<GenericParameterSymbolId>)],
) -> CheckerQueryResult<Vec<(BoundExpressionId, TypeId)>, C::UpstreamError>
where
    C: CheckerRequestContext + CheckerSemanticQueryProvider<GenericConstraintsQuery> + ?Sized,
{
    let mut stated = None;

    for (candidate, omitted) in candidates {
        let Some(mut statement) = Statement::new(request, types, call, candidate, omitted)? else {
            return Ok(Vec::new());
        };

        match statement.fit_arguments()? {
            Fit::Never => continue,
            Fit::Unknown => return Ok(Vec::new()),
            Fit::Fits => {}
        }

        if stated.as_ref().is_some_and(|stated| *stated != statement.expected) {
            return Ok(Vec::new());
        }

        stated = Some(statement.expected);
    }

    Ok(stated.unwrap_or_default())
}

/// Whether an expression can have the type that a parameter asks for.
#[derive(Clone, Copy, Eq, PartialEq)]
enum Fit {
    Fits,
    /// Nothing says yet what the type of a part of the expression is.
    Unknown,
    Never,
}

/// What a candidate states about the arguments of a call that have no type yet.
struct Statement<'unit, C>
where
    C: CheckerRequestContext + ?Sized,
{
    request: CheckerUnitView<'unit, C>,
    types: &'unit CheckedExpressionTypes,
    /// The untyped arguments whose parameters name undecided generic parameters, with the types of these parameters.
    arguments: Vec<(BoundExpressionId, TypeId)>,
    /// The generic arguments of the candidate, where an undecided parameter stands for itself.
    substitution: GenericSubstitutionId,
    undecided: BTreeSet<GenericParameterSymbolId>,
    normalizer: TypeNormalizer<'unit, C>,
    expected: Vec<(BoundExpressionId, TypeId)>,
}

impl<'unit, C> Statement<'unit, C>
where
    C: CheckerRequestContext + CheckerSemanticQueryProvider<GenericConstraintsQuery> + ?Sized,
{
    /// Returns nothing when a statement can't be about any argument, such as when another call has no type yet.
    fn new(
        request: CheckerUnitView<'unit, C>,
        types: &'unit CheckedExpressionTypes,
        call: BoundExpressionId,
        candidate: &CallableCandidate,
        omitted: &[GenericParameterSymbolId],
    ) -> CheckerQueryResult<Option<Self>, C::UpstreamError> {
        let values = request.semantic_values();

        let Some(substitution) = candidate.generic_substitution() else {
            return Ok(None);
        };

        let Some(arguments) = argument_parameters(request, call, candidate) else {
            return Ok(None);
        };

        let untyped = arguments
            .into_iter()
            .filter(|(argument, _)| {
                types.given_value(*argument).is_none_or(|ty| ty.is_recovered())
                    && given_values(request.view(), *argument)
                        .into_iter()
                        .any(|value| takes_stated_type(request, value))
            })
            .collect::<Vec<_>>();

        if untyped.is_empty() {
            return Ok(None);
        }

        let selected = selected_call_generic_arguments(request, call, candidate, omitted, types);
        let data = values.generic_substitution_data(substitution);

        let arguments = data
            .bindings()
            .iter()
            .map(|binding| selected.get(&binding.parameter()).copied().unwrap_or(binding.argument()));

        let substitution = data
            .with_arguments(arguments)
            .expect("each parameter keeps an argument of its kind");

        let substitution = values
            .intern_generic_substitution(substitution)
            .expect("the arguments belong to the store of the unit");

        let undecided = omitted
            .iter()
            .copied()
            .filter(|parameter| !selected.contains_key(parameter))
            .collect();

        let mut statement = Self {
            request,
            types,
            arguments: Vec::new(),
            substitution,
            undecided,
            normalizer: TypeNormalizer::new(request.context(), None),
            expected: Vec::new(),
        };

        // The explicit arguments are part of the parameter types already.
        let selected = statement.substitution_of(selected);

        for (argument, parameter) in untyped {
            let parameter = values
                .substitute_type(parameter, selected)
                .expect("the parameter belongs to the store of the unit");

            if statement.names_undecided(parameter) {
                statement.arguments.push((argument, parameter));
            }
        }

        Ok(Some(statement))
    }

    fn fit_arguments(&mut self) -> CheckerQueryResult<Fit, C::UpstreamError> {
        self.fit_all(self.arguments.clone())
    }

    fn fit_all(
        &mut self,
        parts: impl IntoIterator<Item = (BoundExpressionId, TypeId)>,
    ) -> CheckerQueryResult<Fit, C::UpstreamError> {
        let mut result = Fit::Fits;

        for (expression, parameter) in parts {
            match self.fit(expression, parameter)? {
                Fit::Fits => {}
                Fit::Unknown => result = Fit::Unknown,
                Fit::Never => return Ok(Fit::Never),
            }
        }

        Ok(result)
    }

    /// Finds the types that the parts of an expression have when the expression goes to a parameter.
    fn fit(&mut self, expression: BoundExpressionId, parameter: TypeId) -> CheckerQueryResult<Fit, C::UpstreamError> {
        let view = self.request.view();
        let given = given_values(view, expression);

        if given != [expression] {
            return self.fit_all(given.into_iter().map(|value| (value, parameter)));
        }

        let values = self.request.semantic_values();
        let data = values.type_data(parameter);
        let is_open = self.names_undecided(parameter);

        if let TypeData::TypeParameter(open) = data
            && is_open
        {
            return self.fit_undecided(expression, GenericParameterSymbolId::Type(*open));
        }

        if let TypeData::Nullable(contained) = data
            && is_open
            && !is_absence(self.request, expression)
        {
            return self.fit(expression, *contained);
        }

        if let Some(BoundExpression::Structured(structured)) = view.expression(expression) {
            use BoundStructuredExpressionKind as Kind;

            let operands = structured.operands();

            match (structured.kind(), data) {
                (Kind::Array, TypeData::Array { element, .. }) => {
                    let whole = self.array_of(*element, operands.len());

                    return self.fit_container(expression, whole, operands.iter().map(|value| (*value, *element)));
                }
                (Kind::RepeatedArray | Kind::ArrayGenerator, TypeData::Array { element, .. }) => {
                    return self.fit_all(element_values(view, expression).into_iter().map(|value| (value, *element)));
                }
                (Kind::Tuple, TypeData::Tuple(elements)) if elements.len() == operands.len() => {
                    let parts = operands.iter().copied().zip(elements.iter().copied());

                    return self.fit_container(expression, parameter, parts);
                }
                (Kind::Range, TypeData::Named { .. }) => {
                    let element = self.request.available_compiler_known_symbols().unary_representation_argument(
                        values,
                        RepresentationRole::Range,
                        parameter,
                    );

                    if let Some(element) = element {
                        return self.fit_all(operands.iter().map(|bound| (*bound, element)));
                    }
                }
                (Kind::Borrow, TypeData::Borrow { kind, target }) if structured.borrow_kind() == Some(*kind) => {
                    return self.fit_all(operands.iter().map(|operand| (*operand, *target)));
                }
                _ => {}
            }
        }

        if is_open {
            let is_value = takes_stated_type(self.request, expression) && !is_borrow(self.request, expression);

            // A number or a container isn't a borrow, whatever the open part of the parameter type is.
            if is_value && matches!(data, TypeData::Borrow { .. }) {
                return Ok(Fit::Never);
            }

            return Ok(Fit::Unknown);
        }

        Ok(self.fit_whole(expression, parameter))
    }

    /// Finds the types that the parts of a tuple or an array have. When nothing about the type of the whole is open, the
    /// container has this type, which can be another one than its parts form by themselves, such as with nullable parts.
    fn fit_container(
        &mut self,
        expression: BoundExpressionId,
        whole: TypeId,
        parts: impl IntoIterator<Item = (BoundExpressionId, TypeId)>,
    ) -> CheckerQueryResult<Fit, C::UpstreamError> {
        let before = self.expected.len();
        let fit = self.fit_all(parts)?;

        if fit == Fit::Fits && !self.names_undecided(whole) {
            self.expected.truncate(before);
            self.expected.push((expression, whole));
        }

        Ok(fit)
    }

    /// Compares an expression that has no parts with the type that it has to have.
    fn fit_whole(&mut self, expression: BoundExpressionId, expected: TypeId) -> Fit {
        let actual = self
            .types
            .given_value(expression)
            .filter(|ty| !ty.is_recovered() && !is_never(self.request, *ty));

        if let Some(actual) = actual {
            let is_present = match self.request.semantic_values().type_data(expected) {
                TypeData::Nullable(contained) => *contained == actual.ty(),
                _ => false,
            };

            return if actual.ty() == expected || is_present {
                Fit::Fits
            } else {
                Fit::Never
            };
        }

        if numeric_literal_rejects_type(self.request, expression, expected) {
            return Fit::Never;
        }

        if !takes_stated_type(self.request, expression) {
            return Fit::Unknown;
        }

        self.expected.push((expression, expected));

        Fit::Fits
    }

    /// Finds the type of an expression that decides a generic parameter by itself, from the type equalities that name
    /// this parameter.
    fn fit_undecided(
        &mut self,
        expression: BoundExpressionId,
        parameter: GenericParameterSymbolId,
    ) -> CheckerQueryResult<Fit, C::UpstreamError> {
        let equalities = self.equalities_about(parameter)?;

        if equalities.is_empty() || !takes_stated_type(self.request, expression) {
            return Ok(Fit::Unknown);
        }

        let sides = equalities.iter().flat_map(|&(left, right)| [left, right]).collect::<Vec<_>>();

        for side in sides {
            if self.names_undecided(side) {
                continue;
            }

            // An iteration over a borrowed container gives borrows of its elements.
            let element = match self.request.semantic_values().type_data(side) {
                TypeData::Borrow { target, .. } => Some(*target),
                _ => None,
            };

            for element in [side].into_iter().chain(element) {
                let whole = self.with_elements(expression, element);

                if self.equalities_hold(&equalities, parameter, whole)? {
                    return self.fit(expression, whole);
                }
            }
        }

        Ok(Fit::Never)
    }

    /// Returns the type of a container expression whose elements have a type, or that type for another expression. An
    /// array generator and a repeated array get a length that says nothing.
    fn with_elements(&self, expression: BoundExpressionId, element: TypeId) -> TypeId {
        let Some(BoundExpression::Structured(structured)) = self.request.view().expression(expression) else {
            return element;
        };

        let values = self.request.semantic_values();

        match structured.kind() {
            BoundStructuredExpressionKind::Array
            | BoundStructuredExpressionKind::RepeatedArray
            | BoundStructuredExpressionKind::ArrayGenerator => self.array_of(element, structured.operands().len()),
            BoundStructuredExpressionKind::Range => self
                .request
                .available_compiler_known_symbols()
                .unary_representation_type(values, RepresentationRole::Range, element)
                .expect("the element type belongs to the store of the unit")
                .expect("a program with a range has its type"),
            BoundStructuredExpressionKind::Borrow => match (structured.borrow_kind(), structured.operands()) {
                (Some(kind), [operand]) => values
                    .intern_type(TypeData::Borrow {
                        kind,
                        target: self.with_elements(*operand, element),
                    })
                    .expect("the element type belongs to the store of the unit"),
                _ => element,
            },
            _ => element,
        }
    }

    fn array_of(&self, element: TypeId, length: usize) -> TypeId {
        self.request
            .semantic_values()
            .intern_type(TypeData::Array {
                element,
                length: array_length(self.request, length),
            })
            .expect("the element type belongs to the store of the unit")
    }

    /// Returns the type equalities of the candidate that name one undecided parameter and no other.
    fn equalities_about(
        &self,
        parameter: GenericParameterSymbolId,
    ) -> CheckerQueryResult<Vec<(TypeId, TypeId)>, C::UpstreamError> {
        let values = self.request.semantic_values();
        let owner = values.generic_substitution_data(self.substitution).owner();

        let constraints = self
            .request
            .resolve_symbol_query(SymbolQueryRequest::<GenericConstraintsQuery>::new(owner))?;

        let mut equalities = Vec::new();

        for constraint in constraints.value().constraints() {
            let CheckedConstraintKind::TypeEquality { left, right } = constraint.kind() else {
                continue;
            };

            let [left, right] = [left, right].map(|side| {
                values
                    .substitute_type(side, self.substitution)
                    .expect("a checked constraint belongs to its semantic store")
            });

            let named = values.named_parameters([left, right].map(SemanticReference::Type));
            let mut undecided = named.into_iter().filter(|named| self.undecided.contains(named));

            if undecided.next() == Some(parameter) && undecided.next().is_none() {
                equalities.push((left, right));
            }
        }

        Ok(equalities)
    }

    fn equalities_hold(
        &mut self,
        equalities: &[(TypeId, TypeId)],
        parameter: GenericParameterSymbolId,
        ty: TypeId,
    ) -> CheckerQueryResult<bool, C::UpstreamError> {
        let values = self.request.semantic_values();
        let substitution = self.substitution_of(BTreeMap::from([(parameter, GenericArgument::Type(ty))]));

        for &(left, right) in equalities {
            let [left, right] = [left, right].map(|side| {
                values
                    .substitute_type(side, substitution)
                    .expect("a checked constraint belongs to its semantic store")
            });

            if self.normalizer.normalize_type(left)? != self.normalizer.normalize_type(right)? {
                return Ok(false);
            }
        }

        Ok(true)
    }

    /// Returns a substitution that replaces some parameters of the candidate and leaves the others as they are.
    fn substitution_of(&self, arguments: BTreeMap<GenericParameterSymbolId, GenericArgument>) -> GenericSubstitutionId {
        let values = self.request.semantic_values();
        let owner = values.generic_substitution_data(self.substitution).owner();

        let (parameters, arguments): (Vec<_>, Vec<_>) = arguments.into_iter().unzip();

        let data = GenericSubstitutionData::try_new(owner, parameters, arguments)
            .expect("each parameter has an argument of its kind");

        values
            .intern_generic_substitution(data)
            .expect("the arguments belong to the store of the unit")
    }

    fn names_undecided(&self, ty: TypeId) -> bool {
        self.request
            .semantic_values()
            .named_parameters([SemanticReference::Type(ty)])
            .iter()
            .any(|parameter| self.undecided.contains(parameter))
    }
}

/// Whether an expression can take a type that its context states: a number, an absent value, or a container of such.
fn takes_stated_type<C>(request: CheckerUnitView<'_, C>, expression: BoundExpressionId) -> bool
where
    C: CheckerRequestContext + ?Sized,
{
    use BoundStructuredExpressionKind as Kind;

    let is_container = match request.view().expression(expression) {
        Some(BoundExpression::Structured(structured)) => matches!(
            structured.kind(),
            Kind::Absence
                | Kind::Array
                | Kind::ArrayGenerator
                | Kind::Borrow
                | Kind::Range
                | Kind::RepeatedArray
                | Kind::Tuple
        ),
        _ => false,
    };

    is_container || contextual_numeric_kind(request, expression).is_some()
}

fn is_borrow<C>(request: CheckerUnitView<'_, C>, expression: BoundExpressionId) -> bool
where
    C: CheckerRequestContext + ?Sized,
{
    matches!(
        request.view().expression(expression),
        Some(BoundExpression::Structured(structured)) if structured.kind() == BoundStructuredExpressionKind::Borrow
    )
}
