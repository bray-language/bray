use std::collections::BTreeMap;

use bray_bound_tree::{
    AnyBoundNodeId, BoundBlockItem, BoundExpression, BoundExpressionId, BoundPattern, BoundPatternKind, BoundReferenceTarget, BoundStructuredExpressionKind, BoundUnit,
    CheckedExpressionSemantics, CheckedExpressionTypes, CheckedSemanticSelections, ConstructionTarget,
    SelectedConstructionInput, SelectedOperation, SemanticSelection, StorageAccessPurpose, StorageIdentity,
    StorageIdentityId, StoragePlan,
};
use bray_checker::{
    CheckerUnitView, ConstantChecker, ConstantEvaluationLimits, ConstantForm, ConstantReferenceResolution,
    ConstantTermInput, DefaultConstantChecker, evaluate_constant_term, semantic_unit_context,
};
use bray_diagnostics::DiagnosticBag;
use bray_ir::MirOperand;
use bray_symbols::{
    AnyConstantDefinitionId, AnyLocalSymbolId, AnySymbolId, BorrowKind, ConstantTermData, ConstantTermId,
    SemanticValueStore, TypeData, TypeId,
};

use crate::compilation::Compilation;
use crate::compilation::checker::checker_result;
use crate::compilation::constant::{CompilationConstantTemplateResolver, collect_constant_references};
use crate::fact::{CancellationToken, FactQueryError};

impl Compilation {
    /// Returns the operand for each name of a constant in a unit, in the order of the names.
    pub(super) fn constant_reference_operands(
        &self,
        unit: &BoundUnit,
        types: &CheckedExpressionTypes,
        selections: &CheckedSemanticSelections,
        cancellation: &CancellationToken,
    ) -> Result<(Vec<(BoundExpressionId, MirOperand)>, DiagnosticBag), FactQueryError> {
        let mut operands = Vec::new();
        let mut diagnostics = DiagnosticBag::new();

        let references = collect_constant_references(unit, selections, |_, target, instance| {
            if let Some(instance) = instance {
                return self
                    .resolve_constant_term_reference(
                        instance,
                        None,
                        ConstantEvaluationLimits::default().call_depth(),
                        cancellation,
                        &mut diagnostics,
                    )
                    .map(Some);
            }

            let symbol = match target {
                BoundReferenceTarget::Surface(symbol) => symbol,
                BoundReferenceTarget::Local(AnyLocalSymbolId::Constant(constant)) => {
                    return self
                        .block_constant_reference(unit, constant, cancellation, &mut diagnostics)
                        .map(Some);
                }
                BoundReferenceTarget::Local(_) | BoundReferenceTarget::SelfType(_) => return Ok(None),
                BoundReferenceTarget::Entry(_) => panic!("a constant reference names a declaration, not `old`"),
            };

            if let AnySymbolId::GenericConstParameter(parameter) = symbol {
                let term = self.const_parameter_term(unit.key(), parameter, cancellation)?;

                return Ok(Some(ConstantReferenceResolution::Term(term)));
            }

            if AnyConstantDefinitionId::try_from_any(symbol).is_none() {
                return Ok(None);
            }

            let term = self.constant_reference_term(unit.key(), symbol, cancellation)?;

            self.resolve_constant_term_reference(
                term,
                None,
                ConstantEvaluationLimits::default().call_depth(),
                cancellation,
                &mut diagnostics,
            )
            .map(Some)
        })?;

        for (expression, resolution) in references {
            let ty = types
                .expression(expression)
                .expect("checked constant reference retains its result type")
                .ty();

            let operand = match resolution {
                ConstantReferenceResolution::Value(value) => MirOperand::Constant { value, ty },
                ConstantReferenceResolution::Evaluated(result) => MirOperand::Constant { value: result.value(), ty },
                ConstantReferenceResolution::Term(term) => MirOperand::ConstantTerm { term, ty },
                ConstantReferenceResolution::Cycle { .. } | ConstantReferenceResolution::Invalid => continue,
            };

            operands.push((expression, operand));
        }

        operands.sort_unstable_by_key(|(expression, _)| *expression);

        Ok((operands, diagnostics))
    }

    /// Returns the address of the value in each storage that lives as long as the program. Its value is a constant, and
    /// either a shared borrow reaches it as a temporary, or a local holds it and nothing changes it or takes it away.
    pub(super) fn lasting_constants(
        &self,
        unit: &BoundUnit,
        semantics: &CheckedExpressionSemantics,
        storage: &StoragePlan,
        references: &[(BoundExpressionId, MirOperand)],
        cancellation: &CancellationToken,
    ) -> Result<Vec<(StorageIdentityId, MirOperand)>, FactQueryError> {
        let values = self.semantic_value_store()?;
        let mut constants = Vec::new();

        for (identity, expression) in unchanged_values(unit, semantics.types(), storage) {
            cancellation.check()?;

            if !is_constant_form(unit, semantics.selections(), references, expression) {
                continue;
            }

            let target = expression_type(semantics.types(), expression);
            let ty = values.intern_type(TypeData::Borrow { kind: BorrowKind::Shared, target })?;

            let literal = semantics
                .literals()
                .expression(expression)
                .filter(|value| values.constant_value_data(*value).ty() == target);

            let term = match (named_constant(references, expression), &literal) {
                (Some(MirOperand::Constant { value, .. }), _) | (None, Some(value)) => {
                    values.intern_constant_term(ConstantTermData::Value(*value))?
                }
                (Some(MirOperand::ConstantTerm { term, .. }), _) => *term,
                (Some(operand), _) => panic!("a name of a constant has a constant operand, not {operand:?}"),
                (None, None) => match self.constructed_constant(unit, semantics, expression, cancellation)? {
                    Some(term) => term,
                    None => continue,
                },
            };

            // The term of a value with a generic type gives a value of the concrete type.
            let address = match values.constant_term_data(term) {
                ConstantTermData::Value(value) if values.type_is_concrete(target) => {
                    MirOperand::Constant { value: *value, ty }
                }
                _ => MirOperand::ConstantTerm { term, ty },
            };

            constants.push((identity, address));
        }

        Ok(constants)
    }

    /// Returns the constant that an expression without a name of its own gives. An expression whose evaluation fails gives
    /// none, and neither does one that could fail for some generic arguments.
    fn constructed_constant(
        &self,
        unit: &BoundUnit,
        semantics: &CheckedExpressionSemantics,
        expression: BoundExpressionId,
        cancellation: &CancellationToken,
    ) -> Result<Option<ConstantTermId>, FactQueryError> {
        let values = self.semantic_value_store()?;
        let context = self.checker_context_for(unit.key(), cancellation)?;
        let semantic_context = semantic_unit_context(context.symbols(), unit);
        let request = CheckerUnitView::new(unit, &semantic_context, &context);

        let (references, diagnostics) =
            self.symbolic_references(unit, semantics.selections(), expression, cancellation)?;

        if diagnostics.has_errors() {
            return Ok(None);
        }

        // Without a resolver for calls, an expression that runs a function has no term.
        let input = ConstantTermInput::new(semantics.types(), semantics.selections())
            .with_root(expression)
            .with_references(references)
            .for_definition();

        let (term, diagnostics) =
            checker_result(DefaultConstantChecker.check_constant_term(request, &input))?.into_parts();

        let ConstantForm::Term(term) = term else {
            return Ok(None);
        };

        if diagnostics.has_errors() {
            return Ok(None);
        }

        if !values.constant_term_is_closed(term) {
            return Ok(only_constructs(values, term).then_some(term));
        }

        let resolver = CompilationConstantTemplateResolver::new(self, cancellation);
        let ty = expression_type(semantics.types(), expression);

        let evaluated = checker_result(evaluate_constant_term(&context, term, ty, &resolver, None))?;

        let Some(value) = evaluated.value().as_ref().filter(|_| !evaluated.diagnostics().has_errors()) else {
            return Ok(None);
        };

        Ok(Some(values.intern_constant_term(ConstantTermData::Value(value.value()))?))
    }
}

fn expression_type(types: &CheckedExpressionTypes, expression: BoundExpressionId) -> TypeId {
    types.expression(expression).expect("a checked expression has a type").ty()
}

fn named_constant(
    references: &[(BoundExpressionId, MirOperand)],
    expression: BoundExpressionId,
) -> Option<&MirOperand> {
    references
        .binary_search_by_key(&expression, |(expression, _)| *expression)
        .ok()
        .map(|index| &references[index].1)
}

/// Returns the temporary storage that shared borrows reach, with the expression whose value it holds. The borrowed
/// expression contains that expression, and nothing changes the storage or takes its value away.
fn borrowed_temporaries(unit: &BoundUnit, storage: &StoragePlan) -> BTreeMap<StorageIdentityId, BoundExpressionId> {
    let range = |expression| {
        unit.view()
            .expression(expression)
            .expect("a storage plan names expressions of its unit")
            .origin()
            .source_anchor()
            .range()
    };

    let mut temporaries = storage
        .borrow_capabilities()
        .iter()
        .filter(|borrow| borrow.kind() == BorrowKind::Shared)
        .filter_map(|borrow| {
            let identity = storage.root_identity(borrow.access())?;

            let Some(StorageIdentity::Temporary(owner)) = storage.identity(identity) else {
                return None;
            };

            range(borrow.expression()?)
                .contains_range(range(owner))
                .then_some((identity, owner))
        })
        .collect::<BTreeMap<_, _>>();

    temporaries
}

/// Returns the storage of each local that gets an array of listed elements, with the expression that gives the array.
///
/// An array that repeats one value stays a local, because it would take more space in the program than the code that
/// fills it. A single value stays one because reading it from memory would only cost more.
fn listed_arrays(
    unit: &BoundUnit,
    types: &CheckedExpressionTypes,
    storage: &StoragePlan,
) -> BTreeMap<StorageIdentityId, BoundExpressionId> {
    let values = unit
        .tree()
        .blocks()
        .flat_map(|(_, block)| block.items())
        .filter_map(|item| match item {
            BoundBlockItem::LocalBinding(binding) => Some((binding.pattern(), binding.initializer())),
            _ => None,
        })
        .filter(|(_, value)| {
            matches!(
                unit.view().expression(*value),
                Some(BoundExpression::Structured(structured))
                    if structured.kind() == BoundStructuredExpressionKind::Array
            )
        })
        .collect::<BTreeMap<_, _>>();

    if values.is_empty() {
        return BTreeMap::new();
    }

    storage
        .identity_entries()
        .filter_map(|(identity, model)| {
            let StorageIdentity::LocalOwned(AnyBoundNodeId::Pattern(pattern)) = model else {
                return None;
            };

            let value = *values.get(&pattern)?;

            let is_plain = matches!(
                unit.view().pattern(pattern).map(BoundPattern::kind),
                Some(BoundPatternKind::Binding)
            );

            (is_plain && storage.identity_type(identity) == Some(expression_type(types, value)))
                .then_some((identity, value))
        })
        .collect()
}

/// Returns each storage that could hold a constant for the whole program, with the expression that gives its value:
/// borrowed temporaries and local arrays whose value nothing changes or takes away.
fn unchanged_values(
    unit: &BoundUnit,
    types: &CheckedExpressionTypes,
    storage: &StoragePlan,
) -> BTreeMap<StorageIdentityId, BoundExpressionId> {
    let mut values = borrowed_temporaries(unit, storage);

    values.extend(listed_arrays(unit, types, storage));

    if values.is_empty() {
        return values;
    }

    for plan in storage.access_plans() {
        let keeps_value = matches!(
            storage.effective_purpose(*plan),
            StorageAccessPurpose::Read
                | StorageAccessPurpose::Copy
                | StorageAccessPurpose::Member
                | StorageAccessPurpose::Index
                | StorageAccessPurpose::Slice
                | StorageAccessPurpose::Projection
                | StorageAccessPurpose::Borrow(BorrowKind::Shared)
        );

        // What takes the value of the whole expression evaluates it again.
        if !keeps_value
            && let Some(identity) = storage.root_identity(plan.access())
            && values.get(&identity).is_some_and(|value| *value != plan.expression())
        {
            values.remove(&identity);
        }
    }

    values
}

/// Whether an expression consists only of literals, names of constants and the operations that build a value of them.
fn is_constant_form(
    unit: &BoundUnit,
    selections: &CheckedSemanticSelections,
    references: &[(BoundExpressionId, MirOperand)],
    expression: BoundExpressionId,
) -> bool {
    let mut pending = vec![expression];

    while let Some(expression) = pending.pop() {
        if named_constant(references, expression).is_some() {
            continue;
        }

        if let Some(SemanticSelection::Operation(SelectedOperation::Construction(construction))) =
            selections.expression(expression)
        {
            if matches!(construction.target(), ConstructionTarget::TypeForm { .. }) {
                return false;
            }

            for input in construction.inputs() {
                let SelectedConstructionInput::Explicit { expression, .. } = input else {
                    return false;
                };

                pending.push(*expression);
            }

            continue;
        }

        let bound = unit
            .view()
            .expression(expression)
            .expect("a checked unit forms a complete tree");

        let builds_value = match bound {
            BoundExpression::Literal(_)
            | BoundExpression::Unary(_)
            | BoundExpression::Binary(_)
            | BoundExpression::MemberAccess(_)
            | BoundExpression::Conversion(_) => true,
            BoundExpression::Structured(structured) => matches!(
                structured.kind(),
                BoundStructuredExpressionKind::Unit
                    | BoundStructuredExpressionKind::Absence
                    | BoundStructuredExpressionKind::Tuple
                    | BoundStructuredExpressionKind::Array
                    | BoundStructuredExpressionKind::RepeatedArray
                    | BoundStructuredExpressionKind::Range
                    | BoundStructuredExpressionKind::ElementIndex
            ),
            _ => false,
        };

        if !builds_value {
            return false;
        }

        pending.extend(bound.child_expressions());
    }

    true
}

/// Whether a term that depends on generic arguments has a value for each of them. An operation can fail for some.
fn only_constructs(values: &SemanticValueStore, term: ConstantTermId) -> bool {
    let mut pending = vec![term];

    while let Some(term) = pending.pop() {
        match values.constant_term_data(term) {
            ConstantTermData::Value(_)
            | ConstantTermData::IntegerLiteral { .. }
            | ConstantTermData::Parameter(_)
            | ConstantTermData::TargetProperty(_)
            | ConstantTermData::TraitConstant { .. }
            | ConstantTermData::DefinitionApplication { .. } => {}
            ConstantTermData::Typed { term, .. }
            | ConstantTermData::NullablePresent(term)
            | ConstantTermData::Conversion { operand: term, .. } => pending.push(*term),
            ConstantTermData::Tuple(terms) | ConstantTermData::Array(terms) => pending.extend(terms.iter()),
            ConstantTermData::RepeatedArray { value, count } => pending.extend([*value, *count]),
            ConstantTermData::Product(fields) => pending.extend(fields.iter().map(|(_, term)| *term)),
            ConstantTermData::Union { fields, .. } => pending.extend(fields.iter().map(|(_, term)| *term)),
            _ => return false,
        }
    }

    true
}
