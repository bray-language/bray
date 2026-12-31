use bray_binder::BindingQueryContext;
use bray_diagnostics::{DiagnosticBag, DiagnosticResult};
use bray_lowering::TypeFormPart;
use bray_symbols::{
    AnySymbolId, CallableInstanceData, ExecutionProperty, GenericArgument, GenericOwnerId, ImplementationInstanceId,
    ImplementationSelection, ImplementationSymbolId, SemanticReference, TypeData,
};
use hashbrown::HashSet;

use super::fulfillment::{
    callable_instance, fulfilled_callable, implementation_callable_instance, implementation_fulfillments,
};
use super::parts::whole_type;
use crate::compilation::Compilation;
use crate::compilation::binder::{CompilationBindingContext, binding_query_error};
use crate::compilation::generic_constraint::KnownConditions;
use crate::fact::FactQueryError;

impl Compilation {
    /// Returns the parts that a built-in comparison of a type form compares through, such as `T(Equatable<T>).equals`
    /// for `T?(Equatable<T?>).equals`, or nothing when `callable` is not such a comparison. A tuple has one part for
    /// each element, a struct has one for each field, a union has one for each payload field, all in declaration order, and
    /// every other type has one part.
    pub(in crate::compilation) fn type_form_parts(
        &self,
        binding_context: &CompilationBindingContext<'_>,
        callable: CallableInstanceData,
    ) -> Result<Option<DiagnosticResult<Vec<TypeFormPart>>>, FactQueryError> {
        let symbol = callable.definition().symbol();

        let is_type_form = self
            .available_compiler_known_symbols()
            .symbol_implementation(symbol)
            .is_some_and(bray_compiler_known::ImplementationHook::is_type_form_comparison);

        if !is_type_form {
            return Ok(None);
        }

        let AnySymbolId::TraitCallableFulfillment(fulfillment) = symbol else {
            panic!("a type form comparison fulfills a trait function, not {symbol:?}");
        };

        let member = fulfilled_callable(binding_context, fulfillment)?
            .expect("a built-in type form implementation names its trait");

        let implementation = binding_context
            .containing_symbol(symbol)
            .map_err(binding_query_error)?
            .and_then(GenericOwnerId::try_new)
            .expect("a type form comparison belongs to its implementation");

        let Some(AnySymbolId::Trait(trait_symbol)) =
            binding_context.containing_symbol(member.into()).map_err(binding_query_error)?
        else {
            panic!("a trait function belongs to its trait: {member:?}");
        };

        let values = binding_context.semantic_values();
        let cancellation = binding_context.cancellation();

        let (requirements, diagnostics) = if self.compares_fields(implementation, callable)? {
            // The package of a struct or a union chose what implements the trait for each field.
            let implementation = ImplementationSymbolId::try_from_any(implementation.symbol())
                .expect("a type form comparison belongs to an implementation");

            self.instantiated_parts_requirements(implementation, callable.substitution(), cancellation)?
                .into_parts()
        } else {
            let (requirements, diagnostics) = self
                .constraint_requirements(implementation, callable.substitution(), cancellation)?
                .into_parts();

            let requirements = requirements
                .into_iter()
                .map(|requirement| requirement.required)
                .filter(|requirement| {
                    values.trait_application_data(requirement.trait_application()).definition() == trait_symbol
                })
                .collect();

            (requirements, diagnostics)
        };

        let parts = requirements
            .into_iter()
            .map(|requirement| {
                let application = values.trait_application_data(requirement.trait_application());
                let member = callable_instance(values, member.into(), [application.substitution()])?;

                Ok(TypeFormPart { member, requirement })
            })
            .collect::<Result<Vec<_>, FactQueryError>>()?;

        Ok(Some(DiagnosticResult::new(parts, diagnostics)))
    }

    /// Whether the comparison `callable` of `implementation` compares the fields of a struct or a union.
    fn compares_fields(
        &self,
        implementation: GenericOwnerId,
        callable: CallableInstanceData,
    ) -> Result<bool, FactQueryError> {
        if !self.is_parts_implementation(implementation.symbol()) {
            return Ok(false);
        }

        let values = self.semantic_value_store()?;

        Ok(matches!(
            values.type_data(whole_type(values, callable.substitution())),
            TypeData::Named { .. }
        ))
    }

    /// Returns which of the `declared` promises a built-in comparison of a type form keeps: those that all the
    /// comparisons that it leads to promise too. Returns nothing when `callable` is not such a comparison.
    pub(in crate::compilation) fn type_form_promises(
        &self,
        binding_context: &CompilationBindingContext<'_>,
        callable: CallableInstanceData,
        declared: &[ExecutionProperty],
    ) -> Result<Option<Vec<ExecutionProperty>>, FactQueryError> {
        let Some(reached) = self.reached_comparisons(binding_context, callable)? else {
            return Ok(None);
        };

        let mut diagnostics = DiagnosticBag::new();
        let mut promised = vec![declared.to_vec()];

        for callable in reached.selected.into_iter().chain(reached.open) {
            promised.push(self.promises_of(binding_context, callable, &mut diagnostics)?);
        }

        if reached.is_endless {
            promised.push(Vec::new());
        }

        let shared = ExecutionProperty::ALL
            .into_iter()
            .filter(|property| {
                promised
                    .iter()
                    .all(|properties| properties.iter().any(|promised| promised.implies(*property)))
            })
            .collect::<Vec<_>>();

        // A part that is `confined` but not `pure` leaves the comparison `confined`.
        Ok(Some(
            shared
                .iter()
                .copied()
                .filter(|property| !shared.iter().any(|other| other != property && other.implies(*property)))
                .collect(),
        ))
    }

    /// Whether `callable` is a built-in comparison of a type form that is `const`, which it is when all the comparisons
    /// that it leads to are.
    pub(in crate::compilation) fn type_form_is_constant(
        &self,
        binding_context: &CompilationBindingContext<'_>,
        callable: CallableInstanceData,
    ) -> Result<bool, FactQueryError> {
        let Some(reached) = self.reached_comparisons(binding_context, callable)? else {
            return Ok(false);
        };

        if reached.is_endless || !reached.open.is_empty() {
            return Ok(false);
        }

        for callable in reached.selected {
            if !self.declares_constant_callable(callable.definition(), binding_context.cancellation())? {
                return Ok(false);
            }
        }

        Ok(true)
    }

    /// Returns the comparisons that a built-in comparison of a type form leads to, through the ones of the parts that are
    /// built in too. A type can be among its own parts, so each comparison is followed once.
    fn reached_comparisons(
        &self,
        binding_context: &CompilationBindingContext<'_>,
        callable: CallableInstanceData,
    ) -> Result<Option<ReachedComparisons>, FactQueryError> {
        let mut reached = ReachedComparisons::default();

        // Each comparison with the position of the one that has it as a part.
        let mut followed = vec![(callable, None)];
        let mut known = HashSet::new();
        let mut next = 0;

        known.insert(callable);

        while let Some(&(comparison, _)) = followed.get(next) {
            binding_context.cancellation().check()?;

            let Some(parts) = self.type_form_parts(binding_context, comparison)? else {
                if next == 0 {
                    return Ok(None);
                }

                reached.selected.push(comparison);
                next += 1;

                continue;
            };

            let around = std::iter::successors(Some(next), |position| followed[*position].1)
                .skip(1)
                .map(|position| followed[position].0);

            if self.compares_endlessly(comparison, around)? {
                reached.is_endless = true;

                break;
            }

            // An error in a part was reported where it is written.
            for part in parts.value() {
                match self.part_call(binding_context, *part)? {
                    Some((fulfillment, _)) if known.insert(fulfillment) => followed.push((fulfillment, Some(next))),
                    Some(_) => {}
                    None => reached.open.push(part.member),
                }
            }

            next += 1;
        }

        Ok(Some(reached))
    }

    /// Whether a comparison compares an ever larger version of a type that the comparisons `around` it compare.
    pub(in crate::compilation) fn compares_endlessly(
        &self,
        comparison: CallableInstanceData,
        around: impl IntoIterator<Item = CallableInstanceData>,
    ) -> Result<bool, FactQueryError> {
        let values = self.semantic_value_store()?;

        // A type only grows through the declaration of a struct or a union.
        let named = |comparison: CallableInstanceData| {
            let data = values.generic_substitution_data(comparison.substitution());

            match data.bindings().first()?.argument() {
                GenericArgument::Type(ty) => match values.type_data(ty) {
                    TypeData::Named { definition, substitution } => Some((*definition, *substitution)),
                    _ => None,
                },
                _ => None,
            }
        };

        let Some((definition, substitution)) = named(comparison) else {
            return Ok(false);
        };

        let earlier = around
            .into_iter()
            .filter_map(named)
            .filter(|(earlier, _)| *earlier == definition)
            .map(|(_, substitution)| SemanticReference::Substitution(substitution));

        Ok(values.grows_endlessly(earlier, &SemanticReference::Substitution(substitution)))
    }

    /// Returns the function that carries out a part's comparison and the implementation it belongs to, when the
    /// generic arguments select one.
    pub(in crate::compilation) fn part_call(
        &self,
        binding_context: &CompilationBindingContext<'_>,
        part: TypeFormPart,
    ) -> Result<Option<(CallableInstanceData, ImplementationInstanceId)>, FactQueryError> {
        let values = binding_context.semantic_values();

        let selection =
            self.implementation_selection_result_with_cancellation(part.requirement, binding_context.cancellation())?;

        let ImplementationSelection::Selected(witness) = selection.value() else {
            return Ok(None);
        };

        let implementation = values.implementation_instance_data(*witness);
        let fulfillments = implementation_fulfillments(binding_context, implementation.definition())?;
        let application = values.trait_application_data(part.requirement.trait_application());

        let AnySymbolId::TraitCallableMember(member) = part.member.definition().symbol() else {
            panic!("a type form part is a trait function");
        };

        let fulfillment = implementation_callable_instance(
            binding_context,
            fulfillments.callables,
            member,
            application.substitution(),
            implementation.substitution(),
        )?;

        Ok(fulfillment.map(|fulfillment| (fulfillment.instance(), *witness)))
    }

    /// Returns what a comparison promises.
    fn promises_of(
        &self,
        binding_context: &CompilationBindingContext<'_>,
        callable: CallableInstanceData,
        diagnostics: &mut DiagnosticBag,
    ) -> Result<Vec<ExecutionProperty>, FactQueryError> {
        let signature = self.resolve_callable_instance_signature(
            binding_context,
            callable,
            &KnownConditions::default(),
            diagnostics,
        )?;

        let Some(signature) = signature else {
            return Ok(Vec::new());
        };

        let TypeData::Callable(callable) = binding_context.semantic_values().type_data(signature.callable_type())
        else {
            panic!("a callable signature has a callable type");
        };

        Ok(callable.phase_behaviors().body().execution_properties().to_vec())
    }
}

/// The comparisons that a built-in comparison of a type form leads to in the end.
#[derive(Default)]
struct ReachedComparisons {
    /// The functions of implementations that aren't built in for type forms.
    selected: Vec<CallableInstanceData>,
    /// The trait's functions for parts whose implementation depends on generic parameters.
    open: Vec<CallableInstanceData>,
    /// Whether a part contains ever larger versions of itself. Such a type has an error of its own.
    is_endless: bool,
}
