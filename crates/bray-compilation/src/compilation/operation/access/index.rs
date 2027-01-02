use bray_binder::BindingQueryContext;
use bray_bound_tree::{
    BoundExpression, BoundExpressionId, BoundStructuredExpression, BoundStructuredExpressionKind, BoundUnitView,
    CheckedExpressionSemantics, CheckedExpressionTypes, CheckedSemanticSelections, IndexTarget, SelectedOperation,
    SelectedReceiver, SemanticSelection,
};
use bray_checker::{CheckerRequestContext, CheckerUnitView, numeric_literal_types, semantic_unit_context};
use bray_compiler_known::CompilerKnownOperationRole;
use bray_diagnostics::{
    Diagnostic, DiagnosticArg, DiagnosticBag, DiagnosticKind, DiagnosticLabel, DiagnosticLabelKind, SeverityKind,
};
use bray_symbols::{
    BorrowKind, CheckedConstraintKind, GenericArgument, NamedTypeSymbolId, ReceiverMode, SemanticValueStore, TypeData,
    TypeId,
};

use crate::compilation::Compilation;
use crate::compilation::binder::CompilationBindingContext;
use crate::compilation::operation::OperationSubject;
use crate::compilation::{SemanticDataKind, SemanticQueryContext, SemanticQueryFailure, SemanticQueryViolation};
use crate::fact::{CancellationToken, FactQueryError};

use super::super::constraint::unit_generic_constraints;
use super::super::model::OperationSite;
use super::super::model::{SemanticResolution, TraitOperation, TraitOperationCandidate, candidates_for_literal};
use super::super::query::{expression_contract_failure, expression_type, operation_contract_failure};

impl Compilation {
    pub(in crate::compilation::operation) fn resolve_index_operation(
        &self,
        site: &OperationSite<'_, '_>,
        types: &bray_bound_tree::CheckedExpressionTypes,
        diagnostics: &mut DiagnosticBag,
    ) -> Result<Option<SemanticResolution>, FactQueryError> {
        let binding_context = site.binding_context;
        let unit = site.unit;
        let expression = site.expression;

        let Some(BoundExpression::Structured(index)) = unit.view().expression(expression) else {
            return Err(expression_contract_failure(
                unit.key(),
                expression,
                SemanticQueryViolation::Unsupported(SemanticDataKind::OperationSelection),
            ));
        };

        let Some(receiver) = index.operands().first().copied() else {
            return Ok(None);
        };

        let receiver_type =
            self.resolve_access_subject_type(binding_context, expression_type(types, receiver)?, diagnostics)?;

        let data = binding_context.semantic_values().type_data(receiver_type);

        let built_in = match (index.kind(), data) {
            (BoundStructuredExpressionKind::ElementIndex, TypeData::Array { element, .. }) => {
                Some((IndexTarget::ArrayElement, *element))
            }
            (BoundStructuredExpressionKind::ElementIndex, TypeData::Slice(element)) => {
                Some((IndexTarget::SliceElement, *element))
            }
            (BoundStructuredExpressionKind::SliceIndex, TypeData::Array { element, .. }) => Some((
                IndexTarget::ArraySlice,
                binding_context
                    .semantic_values()
                    .intern_type(TypeData::Slice(*element))
                    .map_err(FactQueryError::SemanticValueStore)?,
            )),
            (BoundStructuredExpressionKind::SliceIndex, TypeData::Slice(element)) => Some((
                IndexTarget::Slice,
                binding_context
                    .semantic_values()
                    .intern_type(TypeData::Slice(*element))
                    .map_err(FactQueryError::SemanticValueStore)?,
            )),
            // An element or a range of elements of a raw data pointer is a raw place. A range has no end that the
            // pointer knows, so it names both bounds.
            (kind, TypeData::Named { definition, .. })
                if crate::compilation::foreign::compiler_known_representation(self, *definition)
                    == Some(bray_compiler_known::RepresentationRole::RawPointer) =>
            {
                let element = self
                    .available_compiler_known_symbols()
                    .unary_representation_argument(
                        binding_context.semantic_values(),
                        bray_compiler_known::RepresentationRole::RawPointer,
                        receiver_type,
                    )
                    .expect("a raw data pointer keeps the type that it points to");

                match kind {
                    BoundStructuredExpressionKind::ElementIndex => Some((IndexTarget::RawElement, element)),
                    BoundStructuredExpressionKind::SliceIndex
                        if index
                            .slice_bounds()
                            .is_some_and(|bounds| bounds.lower().is_some() && bounds.upper().is_some()) =>
                    {
                        Some((
                            IndexTarget::RawRange,
                            binding_context
                                .semantic_values()
                                .intern_type(TypeData::Slice(element))
                                .map_err(FactQueryError::SemanticValueStore)?,
                        ))
                    }
                    _ => None,
                }
            }
            _ => None,
        };

        if let Some((target, result_type)) = built_in {
            let role = bray_compiler_known::RepresentationRole::ScalarUsize;

            let usize_type = self
                .available_compiler_known_symbols()
                .representation_symbol::<bray_symbols::StructSymbolId>(role)
                .ok_or_else(|| {
                    SemanticQueryFailure::contract(
                        SemanticQueryContext::CompilerKnownRepresentation(role),
                        SemanticQueryViolation::Missing(SemanticDataKind::Type),
                    )
                })?;

            let substitution = crate::compilation::substitution::empty_substitution(
                binding_context.semantic_values(),
                usize_type.into(),
            )?;

            let usize_type = binding_context
                .semantic_values()
                .intern_type(TypeData::Named {
                    definition: NamedTypeSymbolId::Struct(usize_type),
                    substitution,
                })
                .map_err(FactQueryError::SemanticValueStore)?;

            let expectations = index.operands().iter().copied().skip(1).map(|operand| (operand, usize_type));

            let operation = SelectedOperation::Index { target, result_type };

            return Ok(Some(SemanticResolution::new(
                expression,
                result_type,
                expectations,
                Some(operation),
            )));
        }

        Ok(None)
    }

    pub(in crate::compilation::operation) fn resolve_custom_index_operation(
        &self,
        key: &OperationSubject,
        binding_context: &CompilationBindingContext<'_>,
        unit: &bray_bound_tree::BoundUnit,
        semantics: &CheckedExpressionSemantics,
        cancellation: &CancellationToken,
        diagnostics: &mut DiagnosticBag,
    ) -> Result<Option<SemanticResolution>, FactQueryError> {
        let types = semantics.types();

        let Some(BoundExpression::Structured(index)) = unit.view().expression(key.expression()) else {
            return Err(operation_contract_failure(
                key,
                SemanticQueryViolation::Unsupported(SemanticDataKind::OperationSelection),
            ));
        };

        let Some((subject, selectors)) = index.operands().split_first() else {
            return Err(operation_contract_failure(
                key,
                SemanticQueryViolation::CountMismatch {
                    data: SemanticDataKind::Type,
                    expected: 1,
                    actual: 0,
                },
            ));
        };

        let context = self.checker_context_for(key.unit(), cancellation)?;
        let semantic_context = semantic_unit_context(binding_context.symbols(), unit);
        let request = CheckerUnitView::new(unit, &semantic_context, &context);

        let source_subject = expression_type(types, *subject)?;
        let subject = self.resolve_access_subject_type(binding_context, source_subject, diagnostics)?;
        let borrow_kind = custom_index_borrow_kind(unit, semantics, self.semantic_value_store()?, key.expression())?;
        let mut selector_types = selector_types(request, types, selectors)?;

        // Without a bound, as in `values[..]`, each contract of the subject fits.
        if selectors.is_empty() {
            let site = OperationSite::new(binding_context, unit, key.expression());

            selector_types =
                self.contract_selector_types(&site, index_role(key, index, borrow_kind)?, subject, diagnostics)?;
        }

        let mut candidates = self.index_candidates(
            key,
            binding_context,
            index,
            subject,
            &selector_types,
            borrow_kind,
            cancellation,
            diagnostics,
        )?;

        if candidates.is_empty() && borrow_kind == BorrowKind::Mutable {
            let shared = self.index_candidates(
                key,
                binding_context,
                index,
                subject,
                &selector_types,
                BorrowKind::Shared,
                cancellation,
                diagnostics,
            )?;

            if let Some(shared) = shared.first() {
                let anchor = index.origin().source_anchor();
                let span = anchor.span();
                let role = index_role(key, index, BorrowKind::Mutable)?;

                diagnostics.add(
                    Diagnostic::new(DiagnosticKind::CheckingMutableIndexContractRequired, SeverityKind::Error)
                        .with_primary_span(span)
                        .with_label(DiagnosticLabel::primary(DiagnosticLabelKind::SelectionFailure, span))
                        .with_arg(DiagnosticArg::referenced_name(bray_diagnostics::DiagnosticName::of(
                            // Mutable index roles are spelled like the trait each one requires.
                            &bray_symbols::SymbolName::try_new(role.as_str())
                                .expect("index operation roles are valid trait names"),
                        ))),
                );

                let result_type = shared.operation.result_type().ok_or_else(|| {
                    operation_contract_failure(key, SemanticQueryViolation::Missing(SemanticDataKind::Type))
                })?;

                return Ok(Some(SemanticResolution::new(key.expression(), result_type, [], None)));
            }
        }

        if candidates.is_empty() {
            let site = OperationSite::new(binding_context, unit, key.expression());
            let role = index_role(key, index, borrow_kind)?;

            if let Some(unimported) =
                self.unimported_operation_diagnostic(&site, role, subject, selector_types.chunks(1))?
            {
                diagnostics.add(unimported);

                return Ok(None);
            }

            // A subject that takes only one type says what the selector should have been.
            if let [selector_type] = self.contract_selector_types(&site, role, subject, diagnostics)?[..] {
                let candidates = self.index_candidates(
                    key,
                    binding_context,
                    index,
                    subject,
                    &[selector_type],
                    borrow_kind,
                    cancellation,
                    diagnostics,
                )?;

                if let Some(candidate) = candidates.into_iter().next() {
                    return Ok(Some(SemanticResolution::new(
                        key.expression(),
                        candidate.operation.result_type(),
                        selectors.iter().map(|selector| (*selector, selector_type)),
                        Some(candidate.operation),
                    )));
                }
            }
        }

        for candidate in &mut candidates {
            // The contract belongs to the reached type. Indexing accepts the receiver's borrow layers.
            if let Some(receiver) = candidate.operand_types.first_mut() {
                *receiver = source_subject;
            }
        }

        let resolution = self.select_operation(
            key,
            binding_context,
            unit,
            types,
            index.operands().iter().copied(),
            candidates.into_iter().map(TraitOperationCandidate::into_candidate),
            cancellation,
            diagnostics,
        )?;

        Ok(resolution.map(|resolution| {
            let Some(SemanticSelection::Operation(SelectedOperation::Index { target, .. })) = resolution.selection()
            else {
                panic!("an index expression must select an index operation: {resolution:?}");
            };

            let selector_type = target
                .custom_selector(binding_context.semantic_values())
                .expect("a custom index operation must have a selector type");

            let literals = selectors
                .iter()
                .filter(|selector| !numeric_literal_types(request, **selector).is_empty())
                .map(|selector| (*selector, selector_type))
                .collect();

            resolution.with_expectations(literals)
        }))
    }

    /// Returns the types that the index contracts of a subject take.
    fn contract_selector_types(
        &self,
        site: &OperationSite<'_, '_>,
        role: CompilerKnownOperationRole,
        subject: TypeId,
        diagnostics: &mut DiagnosticBag,
    ) -> Result<Vec<TypeId>, FactQueryError> {
        let values = site.binding_context.semantic_values();

        let definition = self
            .available_compiler_known_symbols()
            .operation_contract(role)
            .expect("the index contracts are compiler-known")
            .trait_definition();

        let constraints = unit_generic_constraints(site.binding_context, site.unit.key(), diagnostics)?;

        let stated = constraints.iter().filter_map(|constraint| match constraint.kind() {
            CheckedConstraintKind::TraitSatisfaction { subject: stated, application } if stated == subject => {
                Some(application)
            }
            _ => None,
        });

        let mut applications = stated
            .filter(|application| values.trait_application_data(*application).definition() == definition)
            .collect::<Vec<_>>();

        let cancellation = site.binding_context.cancellation();

        for header in self.compatible_implementation_headers(definition, subject, cancellation)? {
            let Some(substitution) = self.match_implementation_subject(
                header.implementation(),
                header.parameters(),
                header.subject(),
                subject,
                cancellation,
            )?
            else {
                continue;
            };

            // Nothing names a type that the subject leaves open.
            if self
                .undetermined_parameter(site, header.implementation(), substitution)?
                .is_some()
            {
                continue;
            }

            applications.push(
                values
                    .substitute_trait_application(header.trait_application(), substitution)
                    .map_err(FactQueryError::SemanticValueStore)?,
            );
        }

        let mut types = Vec::new();

        for application in applications {
            let substitution = values.trait_application_data(application).substitution();
            let substitution = values.generic_substitution_data(substitution);

            let [argument] = substitution.bindings() else {
                panic!("an index contract has one type parameter: {substitution:?}");
            };

            let GenericArgument::Type(ty) = argument.argument() else {
                panic!("the parameter of an index contract is a type: {argument:?}");
            };

            if !types.contains(&ty) {
                types.push(ty);
            }
        }

        Ok(types)
    }

    /// Returns the index contracts of the subject that take one of the selector types.
    #[expect(
        clippy::too_many_arguments,
        reason = "index contracts depend on the subject, the selector types and the requested borrow of one expression"
    )]
    fn index_candidates(
        &self,
        key: &OperationSubject,
        binding_context: &CompilationBindingContext<'_>,
        index: &BoundStructuredExpression,
        subject: TypeId,
        selector_types: &[TypeId],
        borrow_kind: BorrowKind,
        cancellation: &CancellationToken,
        diagnostics: &mut DiagnosticBag,
    ) -> Result<Vec<TraitOperationCandidate>, FactQueryError> {
        let role = index_role(key, index, borrow_kind)?;
        let selector_count = index.operands().len() - 1;

        candidates_for_literal(selector_types, |selector_type| {
            let callable_parameters = if index.kind() == BoundStructuredExpressionKind::SliceIndex {
                let bound = binding_context
                    .semantic_values()
                    .intern_type(TypeData::Nullable(selector_type))
                    .map_err(FactQueryError::SemanticValueStore)?;

                vec![bound; 2]
            } else {
                vec![selector_type]
            };

            self.trait_operation_candidate_data(
                binding_context,
                key.unit(),
                role,
                subject,
                &[selector_type],
                &callable_parameters,
                &vec![selector_type; selector_count],
                TraitOperation::Index(borrow_kind),
                cancellation,
                diagnostics,
            )
        })
    }
}

fn index_role(
    key: &OperationSubject,
    index: &BoundStructuredExpression,
    borrow_kind: BorrowKind,
) -> Result<CompilerKnownOperationRole, FactQueryError> {
    match (index.kind(), borrow_kind) {
        (BoundStructuredExpressionKind::ElementIndex, BorrowKind::Shared) => {
            Ok(CompilerKnownOperationRole::ElementIndex)
        }
        (BoundStructuredExpressionKind::ElementIndex, BorrowKind::Mutable) => {
            Ok(CompilerKnownOperationRole::MutableElementIndex)
        }
        (BoundStructuredExpressionKind::SliceIndex, BorrowKind::Shared) => Ok(CompilerKnownOperationRole::SliceIndex),
        (BoundStructuredExpressionKind::SliceIndex, BorrowKind::Mutable) => {
            Ok(CompilerKnownOperationRole::MutableSliceIndex)
        }
        _ => Err(operation_contract_failure(
            key,
            SemanticQueryViolation::Unsupported(SemanticDataKind::OperationSelection),
        )),
    }
}

/// Returns the types that the selector can have. A bound with a type of its own decides, and literals leave a choice.
fn selector_types<C>(
    request: CheckerUnitView<'_, C>,
    types: &CheckedExpressionTypes,
    selectors: &[BoundExpressionId],
) -> Result<Vec<TypeId>, FactQueryError>
where
    C: CheckerRequestContext + ?Sized,
{
    let mut choice = None;

    for selector in selectors {
        let literal_types = numeric_literal_types(request, *selector);

        if literal_types.is_empty() {
            return Ok(vec![expression_type(types, *selector)?]);
        }

        choice.get_or_insert(literal_types);
    }

    Ok(choice.unwrap_or_default())
}

/// Returns the access that the program needs to what an index reaches.
///
/// The type of the reached value decides which methods it has. So an index before a method call shares the value until
/// the call has a method, and the next round of the selection borrows it as that method declares. In the same way, a
/// reached mutable borrow is lent on where the program uses it as a value, which needs mutable access to it.
fn custom_index_borrow_kind(
    unit: &bray_bound_tree::BoundUnit,
    semantics: &CheckedExpressionSemantics,
    values: &SemanticValueStore,
    expression: BoundExpressionId,
) -> Result<BorrowKind, FactQueryError> {
    let view = unit.view();
    let mut child = expression;

    while let Some(parent) = view.expression_parent(child) {
        let parent_expression = view.expression(parent).ok_or_else(|| {
            expression_contract_failure(
                unit.key(),
                parent,
                SemanticQueryViolation::Missing(SemanticDataKind::BoundExpression),
            )
        })?;

        match parent_expression {
            BoundExpression::Assignment(assignment) if assignment.operands().first() == Some(&child) => {
                return Ok(BorrowKind::Mutable);
            }
            BoundExpression::Structured(structured)
                if structured.operands().first() == Some(&child)
                    && structured.kind() == BoundStructuredExpressionKind::Borrow =>
            {
                return structured.borrow_kind().ok_or_else(|| {
                    expression_contract_failure(
                        unit.key(),
                        parent,
                        SemanticQueryViolation::Unsupported(SemanticDataKind::OperationSelection),
                    )
                });
            }
            BoundExpression::Structured(structured)
                if structured.operands().first() == Some(&child)
                    && matches!(
                        structured.kind(),
                        BoundStructuredExpressionKind::ElementIndex
                            | BoundStructuredExpressionKind::SliceIndex
                            | BoundStructuredExpressionKind::NullablePropagation
                    ) =>
            {
                child = parent;
            }
            BoundExpression::MemberAccess(_) | BoundExpression::TraitQualifiedMember(_)
                if parent_expression.child_expressions().next() == Some(child) =>
            {
                if let Some(mode) = called_receiver_mode(view, semantics.selections(), parent) {
                    return Ok(match mode {
                        ReceiverMode::Mutable => BorrowKind::Mutable,
                        ReceiverMode::Shared | ReceiverMode::Consuming | ReceiverMode::ConsumingMutable => {
                            BorrowKind::Shared
                        }
                    });
                }

                child = parent;
            }
            // A pattern borrows what it matches.
            BoundExpression::Match(_) => return Ok(BorrowKind::Shared),
            _ => break,
        }
    }

    let value = semantics.types().expression(child).map(|value| values.type_data(value.ty()));

    Ok(match value {
        Some(TypeData::Borrow { kind: BorrowKind::Mutable, .. }) => BorrowKind::Mutable,
        _ => BorrowKind::Shared,
    })
}

/// Returns how the method that a member names takes its receiver, once a call of the member has selected it.
fn called_receiver_mode(
    view: BoundUnitView<'_>,
    selections: &CheckedSemanticSelections,
    member: BoundExpressionId,
) -> Option<ReceiverMode> {
    let call = view.expression_parent(member).filter(|_| view.is_callee(member))?;

    let Some(SemanticSelection::Call(call)) = selections.expression(call) else {
        return None;
    };

    call.receiver().map(SelectedReceiver::mode)
}
