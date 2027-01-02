//! What each part of a type implements when the type gets a trait from its parts.

use std::sync::Arc;

use bray_binder::BindingQueryContext;
use bray_diagnostics::{
    Diagnostic, DiagnosticBag, DiagnosticRelatedLocation, DiagnosticRelatedLocationKind, DiagnosticResult,
};
use bray_symbols::{
    CheckedConstraintKind, GenericOwnerId, GenericSubstitutionId, ImplementationInstanceId,
    ImplementationRequirementKey, ImplementationSymbolId, NamedTypeSymbolId, SemanticReference, TraitApplicationId,
    TraitSymbolId, TypeData,
};

use crate::compilation::Compilation;
use crate::compilation::generic_constraint::ConstraintEvidence;
use crate::compilation::implementation::choice::ConstrainingScope;
use crate::compilation::implementation::coherence::has_overlap;
use crate::compilation::implementation::imported::NeededTrait;
use crate::compilation::implementation::parts::model::PartsImplementation;
use crate::compilation::substitution::open_named_type;
use crate::compilation::type_parts::TypePart;
use crate::fact::{CancellationToken, CompilationFactKey, FactQueryError};

impl Compilation {
    /// Returns what the type of each part of a struct or a union implements, in declaration order, when the type gets a trait
    /// from its parts. Each application states the implementation that the package of the type selects.
    ///
    /// The diagnostics say which parts don't implement the trait.
    pub(in crate::compilation) fn parts_requirements(
        &self,
        subject: NamedTypeSymbolId,
        definition: TraitSymbolId,
        cancellation: &CancellationToken,
    ) -> Result<Arc<DiagnosticResult<Vec<TraitApplicationId>>>, FactQueryError> {
        let cell = self.state.parts_requirements.cell((subject, definition));

        cell.get_or_compute(
            &self.state.fact_runtime,
            CompilationFactKey::PartsRequirements(subject, definition),
            cancellation,
            || {
                if self.is_imported_type(subject)? {
                    let representation = self.declared_type_representation_with_cancellation(subject, cancellation)?;

                    let requirements = representation
                        .value()
                        .parts_implementations()
                        .iter()
                        .find(|implementation| implementation.definition() == definition)
                        .map_or_else(Vec::new, |implementation| implementation.requirements().to_vec());

                    return Ok(Arc::new(DiagnosticResult::without_diagnostics(requirements)));
                }

                self.compute_parts_requirements(subject, definition, cancellation).map(Arc::new)
            },
        )
        .cloned()
    }

    fn compute_parts_requirements(
        &self,
        subject: NamedTypeSymbolId,
        definition: TraitSymbolId,
        cancellation: &CancellationToken,
    ) -> Result<DiagnosticResult<Vec<TraitApplicationId>>, FactQueryError> {
        let Some(parts) = self.parts_implementation(definition, cancellation)? else {
            return Ok(DiagnosticResult::without_diagnostics(Vec::new()));
        };

        let values = self.semantic_value_store()?;
        let open = open_named_type(&self.binding_context(cancellation)?, subject)?;
        let arguments = self.open_arguments(subject, cancellation)?;

        let scope = ConstrainingScope {
            declaration: GenericOwnerId::try_new(parts.symbol.into_any()).expect("an implementation can be generic"),
            arguments: Some(parts.arguments(values, open)?),
        };

        let fields = self.type_fields(subject, arguments, cancellation)?.unwrap_or_default();

        let mut known = self.constraints_for_parts(subject, parts, cancellation)?;

        for condition in self.parts_conditions(subject, definition, cancellation)?.iter().copied() {
            let application = parts.part_requirement(values, condition)?.trait_application();

            // The check of the fields reports a condition that no use can meet.
            if !self.is_never_implemented(condition, application, cancellation)? {
                known.extend(parts.satisfactions(values, condition)?);
            }
        }

        let mut requirements = Vec::with_capacity(fields.len());
        let mut diagnostics = DiagnosticBag::new();

        for field in fields.iter() {
            let implemented = parts.requirement(values, field.ty)?;

            if values.type_has_error(field.ty) {
                requirements.push(implemented.trait_application());

                continue;
            }

            let requirement = parts.part_requirement(values, field.ty)?;

            if !known.contains(&parts.satisfactions(values, field.ty)?[0]) {
                let (meets, selection_diagnostics) = self.part_meets(parts, field.ty, &known, cancellation)?;

                // The overlap of several implementations has its own error.
                if !meets && !has_overlap(&selection_diagnostics) {
                    diagnostics.add_range(self.missing_part_diagnostic(
                        subject,
                        definition,
                        field,
                        requirement,
                        &known,
                        cancellation,
                    )?);
                }
            }

            requirements.push(
                self.stated_requirement(implemented, Some(scope), cancellation)?
                    .trait_application(),
            );
        }

        Ok(DiagnosticResult::new(requirements, diagnostics))
    }

    /// Returns the errors of the parts of a type that lack a trait that the type asks for.
    pub(in crate::compilation) fn missing_part_diagnostics(
        &self,
        subject: NamedTypeSymbolId,
        cancellation: &CancellationToken,
    ) -> Result<DiagnosticBag, FactQueryError> {
        let mut diagnostics = DiagnosticBag::new();

        for (definition, _) in &self.part_traits(subject, cancellation)?.value().named {
            diagnostics.add_range(self.repeated_part_trait(subject, *definition, cancellation)?);

            // The type can ask for several traits, and every one has its own errors.
            diagnostics.add_range(
                self.parts_requirements(subject, *definition, cancellation)?
                    .diagnostics()
                    .iter()
                    .cloned(),
            );
        }

        Ok(diagnostics)
    }

    /// Returns the error of a part that lacks the trait that its type asks for.
    fn missing_part_diagnostic(
        &self,
        subject: NamedTypeSymbolId,
        definition: TraitSymbolId,
        part: &TypePart,
        requirement: ImplementationRequirementKey,
        known: &[CheckedConstraintKind],
        cancellation: &CancellationToken,
    ) -> Result<Option<Diagnostic>, FactQueryError> {
        let context = self.binding_context(cancellation)?;
        let checker = self.checker_context(cancellation)?;

        let place = part.field.and_then(|field| context.symbols().declaration_syntax_anchor(field));

        // A built-in type has no places.
        let (Some(span), Some(place)) = (self.part_trait_span(subject, definition, cancellation)?, place) else {
            return Ok(None);
        };

        let unimported = self.unimported_implementation(
            &context,
            &[part.ty],
            NeededTrait::Application(requirement.trait_application()),
            ConstraintEvidence::new(known),
        )?;

        let diagnostic = match unimported {
            Some(found) => {
                bray_checker::unimported_implementation_diagnostic(&checker, span, found.implementation, found.subject)?
                    .with_related_location(DiagnosticRelatedLocation::new(
                        DiagnosticRelatedLocationKind::PartWithoutTrait,
                        place.span(),
                    ))
            }
            None => bray_checker::part_lacks_trait_diagnostic(
                &checker,
                span,
                place.span(),
                part.ty,
                requirement.trait_application(),
            )?,
        };

        Ok(Some(diagnostic))
    }

    /// Returns what the parts of a type implement for the arguments of `implementation`, an instance of `parts`. The
    /// arguments also say which implementations satisfy the conditions of the type.
    pub(in crate::compilation::implementation) fn instantiated_parts_requirements(
        &self,
        parts: PartsImplementation,
        implementation: GenericSubstitutionId,
        cancellation: &CancellationToken,
    ) -> Result<DiagnosticResult<Vec<ImplementationRequirementKey>>, FactQueryError> {
        let values = self.semantic_value_store()?;

        let (subject, substitution) = match *values.type_data(parts.whole_type(values, implementation)) {
            TypeData::Named { definition, substitution } => (definition, substitution),
            // The use of the implementation chose what implements the trait for each element.
            TypeData::Tuple(_) => {
                let owner = GenericOwnerId::try_new(parts.symbol.into_any()).expect("an implementation can be generic");
                let constraint = parts.part_constraint(values)?;

                let (requirements, diagnostics) =
                    self.constraint_requirements(owner, implementation, cancellation)?.into_parts();

                let elements = requirements
                    .into_iter()
                    .filter(|requirement| requirement.constraint == constraint)
                    .map(|requirement| requirement.required)
                    .collect();

                return Ok(DiagnosticResult::new(elements, diagnostics));
            }
            _ => panic!("only a struct, a union or a tuple has parts: {implementation:?}"),
        };

        let requirements = self.parts_requirements(subject, parts.named(values), cancellation)?;
        let fields = self.type_fields(subject, substitution, cancellation)?.unwrap_or_default();

        // The type and the implementation each state what satisfies their own constraints.
        let arguments = values.generic_substitution_data(substitution);

        // The nested choices are shared.
        let choices = arguments
            .choices()
            .iter()
            .chain(values.generic_substitution_data(implementation).choices())
            .cloned();

        let arguments = values.intern_generic_substitution(arguments.clone().with_choices(choices))?;

        requirements
            .value()
            .iter()
            .zip(fields.iter())
            .map(|(application, field)| {
                Ok(ImplementationRequirementKey::new(
                    field.ty,
                    values.substitute_trait_application(*application, arguments)?,
                ))
            })
            .collect::<Result<Vec<_>, FactQueryError>>()
            .map(|parts| DiagnosticResult::new(parts, requirements.diagnostics().clone()))
    }

    /// Returns the implementations that the code of a declaration can use through its constraints, each after what the
    /// constraint itself asks for.
    ///
    /// These are its [`Self::constraint_requirements`]. An implementation for types that get its trait from their parts
    /// uses one for each part of a struct or a union, also where the declaration of that type decides it.
    pub(in crate::compilation) fn used_requirements(
        &self,
        owner: GenericOwnerId,
        substitution: GenericSubstitutionId,
        cancellation: &CancellationToken,
    ) -> Result<Vec<[ImplementationRequirementKey; 2]>, FactQueryError> {
        let values = self.semantic_value_store()?;
        let requirements = self.constraint_requirements(owner, substitution, cancellation)?;

        let mut used = requirements
            .value()
            .iter()
            .map(|requirement| [requirement.constraint, requirement.required])
            .collect::<Vec<_>>();

        let parts = match ImplementationSymbolId::try_from_any(owner.symbol()) {
            Some(implementation) => self.as_parts_implementation(implementation, cancellation)?,
            None => None,
        };

        let Some(parts) = parts else {
            return Ok(used);
        };

        let whole = parts.whole_type(values, substitution);

        if parts.names_part(values, substitution) || !self.names_for_parts(whole, parts.named(values), cancellation)? {
            return Ok(used);
        }

        let constraint = parts.part_constraint(values)?;

        used.retain(|[asked, _]| *asked != constraint);

        for required in self.instantiated_parts_requirements(parts, substitution, cancellation)?.value() {
            // Two parts of one type use the same implementation.
            if !used.contains(&[constraint, *required]) {
                used.push([constraint, *required]);
            }
        }

        Ok(used)
    }

    /// Whether an implementation is among those `inside` of which it is needed. An ever larger version of it also counts.
    /// A type that contains ever larger versions of itself has its own error.
    pub(in crate::compilation) fn leads_to_itself(
        &self,
        witness: ImplementationInstanceId,
        inside: &[ImplementationInstanceId],
    ) -> Result<bool, FactQueryError> {
        if inside.contains(&witness) {
            return Ok(true);
        }

        let values = self.semantic_value_store()?;
        let instance = values.implementation_instance_data(witness);

        let earlier = inside
            .iter()
            .map(|witness| values.implementation_instance_data(*witness))
            .filter(|earlier| earlier.definition() == instance.definition())
            .map(|earlier| SemanticReference::Substitution(earlier.substitution()));

        Ok(values.grows_endlessly(earlier, &SemanticReference::Substitution(instance.substitution())))
    }
}
