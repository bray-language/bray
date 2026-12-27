use std::collections::BTreeSet;

use bray_binder::BindingQueryContext;
use bray_bound_tree::{BoundExpression, BoundExpressionId, BoundReferenceTarget, BoundStructConstructionExpression};
use bray_checker::{ConstructionInputSurface, OperationCandidateState};
use bray_compiler_known::RepresentationRole;
use bray_diagnostics::{
    Diagnostic, DiagnosticArg, DiagnosticBag, DiagnosticKind, DiagnosticLabel, DiagnosticLabelKind, SeverityKind,
};
use bray_symbols::{AnySymbolId, NamedTypeSymbolId, SemanticValueStore, TypeData, TypeId};

use super::super::super::Compilation;
use super::super::super::binder::CompilationBindingContext;
use super::super::model::SemanticResolution;
use super::super::query::{construction_operands, operation_contract_failure};
use super::super::trait_view::is_unresolved;
use crate::compilation::operation::OperationSubject;
use crate::compilation::substitution::{named_type, open_named_type};
use crate::compilation::{SemanticDataKind, SemanticQueryViolation};
use crate::fact::{CancellationToken, FactQueryError};

impl Compilation {
    pub(in crate::compilation::operation) fn resolve_construction_operation(
        &self,
        key: &OperationSubject,
        binding_context: &CompilationBindingContext<'_>,
        unit: &bray_bound_tree::BoundUnit,
        semantics: &bray_bound_tree::CheckedExpressionSemantics,
        cancellation: &CancellationToken,
        diagnostics: &mut DiagnosticBag,
    ) -> Result<Option<SemanticResolution>, FactQueryError> {
        let types = semantics.types();

        let expression = unit.view().expression(key.expression()).ok_or_else(|| {
            operation_contract_failure(key, SemanticQueryViolation::Missing(SemanticDataKind::BoundExpression))
        })?;

        let Some(result_type) =
            self.construction_result_type(binding_context, unit, semantics, key.expression(), diagnostics)?
        else {
            if let Some(variant) = self.unqualified_variant_reference(unit, key.expression()) {
                diagnostics.add(super::union::unqualified_variant_diagnostic(
                    variant,
                    DiagnosticKind::BindingUnresolvedName,
                ));
            }

            return Ok(None);
        };

        let is_box = matches!(expression, BoundExpression::BoxConstruction(_));
        let values = binding_context.semantic_values();
        let error = error_type(values)?;

        // Another error already says what is wrong with the type.
        if !is_box && values.contains_type(result_type, error) {
            return Ok(Some(SemanticResolution::new(key.expression(), result_type, [], None)));
        }

        if matches!(expression, BoundExpression::StructConstruction(_))
            && !self.is_made_from_fields(binding_context, result_type)
        {
            let context = self.checker_context_for(key.unit(), cancellation)?;

            let span = expression.origin().source_anchor().span();

            diagnostics.add(
                Diagnostic::new(DiagnosticKind::CheckingTypeNotConstructible, SeverityKind::Error)
                    .with_primary_span(span)
                    .with_label(DiagnosticLabel::primary(DiagnosticLabelKind::SelectionFailure, span))
                    .with_arg(DiagnosticArg::actual_type(bray_checker::diagnostic_type(
                        &context,
                        result_type,
                    )?)),
            );

            return Ok(Some(SemanticResolution::new(key.expression(), result_type, [], None)));
        }

        if is_box && is_unresolved(values, result_type) {
            return Ok(None);
        }

        if is_box && values.is_owned_view(result_type) && construction_operands(expression).next().is_some() {
            let selected = self.resolve_view_construction(
                key,
                binding_context,
                unit,
                types,
                (expression, result_type),
                cancellation,
                diagnostics,
            )?;

            return Ok(Some(SemanticResolution::new(key.expression(), result_type, [], selected)));
        }

        let candidate = match expression {
            BoundExpression::StructConstruction(_) => self.struct_construction_candidate(
                binding_context,
                (unit.view(), key.expression()),
                result_type,
                diagnostics,
            )?,
            BoundExpression::LeadingDotVariant(variant) => self.leading_dot_variant_candidate(
                binding_context,
                (unit.view(), key.expression()),
                result_type,
                variant.selector(),
                diagnostics,
            )?,
            BoundExpression::UnqualifiedVariant(variant) => self.unqualified_variant_candidate(
                binding_context,
                (unit.view(), key.expression()),
                result_type,
                variant,
                diagnostics,
            )?,
            BoundExpression::MemberAccess(_) => self.union_variant_construction_candidate(
                binding_context,
                unit,
                key.expression(),
                result_type,
                diagnostics,
            )?,
            BoundExpression::Call(call) => {
                let candidate = self.union_variant_construction_candidate(
                    binding_context,
                    unit,
                    call.callee(),
                    result_type,
                    diagnostics,
                )?;

                let Some(candidate) = candidate else {
                    return Ok(None);
                };

                Some(candidate)
            }
            BoundExpression::BoxConstruction(_) => {
                self.type_form_construction_candidate(key, binding_context, result_type, cancellation, diagnostics)?
            }
            _ => {
                return Err(operation_contract_failure(
                    key,
                    SemanticQueryViolation::Unsupported(SemanticDataKind::OperationSelection),
                ));
            }
        };

        if candidate.is_none() && matches!(expression, BoundExpression::UnqualifiedVariant(_)) {
            return Ok(Some(SemanticResolution::new(key.expression(), result_type, [], None)));
        }

        let expectations = candidate
            .as_ref()
            .map(|candidate| bray_checker::construction_input_expectations(unit.view(), key.expression(), candidate))
            .unwrap_or_default();

        let selected = self.select_operation(
            key,
            binding_context,
            unit,
            types,
            construction_operands(expression),
            candidate,
            cancellation,
            diagnostics,
        )?;

        // The expected input types can make a rejected candidate applicable in the next round of type checking.
        Ok(Some(
            selected
                .unwrap_or_else(|| SemanticResolution::new(key.expression(), result_type, [], None))
                .with_expectations(expectations),
        ))
    }

    /// Returns whether a construction can use the inputs that a declaration has. An input comes with whether its default
    /// has an error.
    pub(super) fn declared_inputs_state(
        &self,
        inputs: &[(ConstructionInputSurface, bool)],
        diagnostics: &mut DiagnosticBag,
    ) -> Result<OperationCandidateState, FactQueryError> {
        let mut names = BTreeSet::new();

        // The construction carries the error of a repeated name, so that nothing uses it any further.
        if !inputs.iter().all(|(input, _)| names.insert(input.name())) {
            *diagnostics = diagnostics.merged(self.product_source_graph()?.diagnostics());

            return Ok(OperationCandidateState::Recovered);
        }

        Ok(if inputs.iter().any(|(_, is_recovered)| *is_recovered) {
            OperationCandidateState::Recovered
        } else {
            OperationCandidateState::Available
        })
    }

    fn construction_result_type(
        &self,
        binding_context: &CompilationBindingContext<'_>,
        unit: &bray_bound_tree::BoundUnit,
        semantics: &bray_bound_tree::CheckedExpressionSemantics,
        expression: BoundExpressionId,
        diagnostics: &mut DiagnosticBag,
    ) -> Result<Option<TypeId>, FactQueryError> {
        let types = semantics.types();

        if let Some(BoundExpression::StructConstruction(construction)) = unit.view().expression(expression)
            && let Some(head) = construction.head()
        {
            if let Some(bray_bound_tree::SemanticSelection::Operation(bray_bound_tree::SelectedOperation::Member(
                target,
            ))) = semantics.selections().expression(head)
                && target.is_type_qualifier()
            {
                return Ok(target.result_type());
            }

            // A head with generic arguments, as in `Holder<u32> { value = 1 }`, names the whole type.
            if let Some(BoundExpression::Name(name)) = unit.view().expression(head)
                && name.generic_argument_list().is_some()
            {
                return self
                    .stated_construction_type(binding_context, unit, types, head, diagnostics)
                    .map(Some);
            }
        }

        if let Some(result) = self.qualified_union_result_type(binding_context, unit, types, expression, diagnostics)? {
            return Ok(Some(result));
        }

        if let Some(result) = types.expression(expression)
            && !result.is_recovered()
        {
            return Ok(Some(result.ty()));
        }

        if matches!(unit.view().expression(expression), Some(BoundExpression::BoxConstruction(_))) {
            return Ok(None);
        }

        let Some(BoundExpression::StructConstruction(construction)) = unit.view().expression(expression) else {
            return Ok(None);
        };

        self.named_construction_type(binding_context, unit, semantics, construction)
    }

    /// Returns the type that a name with generic arguments states, or the error type after an error in it.
    fn stated_construction_type(
        &self,
        binding_context: &CompilationBindingContext<'_>,
        unit: &bray_bound_tree::BoundUnit,
        types: &bray_bound_tree::CheckedExpressionTypes,
        name: BoundExpressionId,
        diagnostics: &mut DiagnosticBag,
    ) -> Result<TypeId, FactQueryError> {
        match self.member_receiver_type(binding_context, unit, types, name, diagnostics)? {
            Some(ty) => Ok(ty),
            None => error_type(binding_context.semantic_values()),
        }
    }

    /// Returns the type that a struct construction names.
    fn named_construction_type(
        &self,
        binding_context: &CompilationBindingContext<'_>,
        unit: &bray_bound_tree::BoundUnit,
        semantics: &bray_bound_tree::CheckedExpressionSemantics,
        construction: &BoundStructConstructionExpression,
    ) -> Result<Option<TypeId>, FactQueryError> {
        let Some(head) = construction.head() else {
            return Ok(None);
        };

        if unit.view().is_compile_time_qualifier(head, Some(semantics.selections()))
            && let Some(result) = semantics.types().expression(head).filter(|result| !result.is_recovered())
        {
            return Ok(Some(result.ty()));
        }

        let Some(BoundExpression::Name(name)) = unit.view().expression(head) else {
            return Ok(None);
        };

        let BoundReferenceTarget::Surface(AnySymbolId::Struct(structure)) = name.target() else {
            return Ok(None);
        };

        complete_named_type(binding_context, NamedTypeSymbolId::Struct(structure))
    }

    /// Whether source can construct the values of a type from fields. The compiler makes the values of the types that it
    /// represents itself, except for those of the unit type.
    fn is_made_from_fields(&self, binding_context: &CompilationBindingContext<'_>, ty: TypeId) -> bool {
        let values = binding_context.semantic_values();

        let structure = match values.type_data(ty) {
            TypeData::Named {
                definition: NamedTypeSymbolId::Struct(structure), ..
            } => *structure,
            _ => return false,
        };

        // Only the selected Storage<T> implementation can establish a heap handle's allocation.
        binding_context.symbols().compiler_known_provider().heap_storage_policy() != Some(structure)
            && self
                .available_compiler_known_symbols()
                .type_representation(values, ty)
                .is_none_or(|representation| representation == RepresentationRole::Unit)
    }

    fn qualified_union_result_type(
        &self,
        binding_context: &CompilationBindingContext<'_>,
        unit: &bray_bound_tree::BoundUnit,
        types: &bray_bound_tree::CheckedExpressionTypes,
        expression: BoundExpressionId,
        diagnostics: &mut DiagnosticBag,
    ) -> Result<Option<TypeId>, FactQueryError> {
        let member = match unit.view().expression(expression) {
            Some(BoundExpression::Call(call)) => {
                let Some(BoundExpression::MemberAccess(member)) = unit.view().expression(call.callee()) else {
                    return Ok(None);
                };

                member
            }
            Some(BoundExpression::MemberAccess(member)) => member,
            _ => return Ok(None),
        };

        let named_receiver = match unit.view().expression(member.receiver()) {
            Some(BoundExpression::Name(receiver)) => Some(receiver),
            _ => None,
        };

        // A receiver with generic arguments, as in `Edge<u32>.Open`, names the whole type.
        if named_receiver.is_some_and(|receiver| receiver.generic_argument_list().is_some()) {
            return self
                .stated_construction_type(binding_context, unit, types, member.receiver(), diagnostics)
                .map(Some);
        }

        if let Some(receiver) = named_receiver
            && let BoundReferenceTarget::Surface(AnySymbolId::Union(union)) = receiver.target()
            && let Some(result) = types.expression(expression)
            && !result.is_recovered()
        {
            let data = binding_context.semantic_values().type_data(result.ty());

            if matches!(
                data,
                bray_symbols::TypeData::Named {
                    definition: NamedTypeSymbolId::Union(definition),
                    ..
                } if *definition == union
            ) {
                return Ok(Some(result.ty()));
            }
        }

        if let Some(result) = types.expression(member.receiver())
            && !result.is_recovered()
        {
            let data = binding_context.semantic_values().type_data(result.ty());

            if matches!(
                data,
                bray_symbols::TypeData::Named { definition: NamedTypeSymbolId::Union(_), .. }
            ) {
                return Ok(Some(result.ty()));
            }
        }

        let Some(receiver) = named_receiver else {
            return Ok(None);
        };

        let BoundReferenceTarget::Surface(AnySymbolId::Union(union)) = receiver.target() else {
            return Ok(None);
        };

        complete_named_type(binding_context, NamedTypeSymbolId::Union(union))
    }
}

/// Returns the type that the name of a definition gives by itself. The name of a generic definition leaves its
/// arguments open.
fn complete_named_type(
    binding_context: &CompilationBindingContext<'_>,
    definition: NamedTypeSymbolId,
) -> Result<Option<TypeId>, FactQueryError> {
    let ty = named_type(binding_context.semantic_values(), definition)?;

    Ok((open_named_type(binding_context, definition)? == ty).then_some(ty))
}

fn error_type(values: &SemanticValueStore) -> Result<TypeId, FactQueryError> {
    values.intern_type(TypeData::Error).map_err(FactQueryError::SemanticValueStore)
}

#[cfg(test)]
mod tests {
    use bray_diagnostics::DiagnosticKind;

    use crate::test_support::{compilation, diagnostic_kinds};

    #[test]
    fn a_construction_with_repeated_field_names_reports_only_the_declaration() {
        for source in [
            "struct Order { a: i32; a: i32; }\nfunc make() -> Order { return Order { a = 1 }; }\n",
            "struct Order { a: i32; b: i32; b: bool; }\nfunc make() -> Order { return Order { a = 1, b = 2 }; }\n",
            "union Order { Some(a: i32, a: i32); None; }\nfunc make() -> Order { return Order.Some(a = 1); }\n",
        ] {
            let compilation = compilation(&format!("module app;\n{source}"));

            assert_eq!(
                diagnostic_kinds(compilation.check_diagnostics()),
                [DiagnosticKind::DeclarationDuplicateName],
                "{source}"
            );
        }
    }
}
