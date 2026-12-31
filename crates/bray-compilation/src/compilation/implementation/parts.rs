//! Traits that a type gets from its parts: a tuple from its elements, and a struct or a union from its fields when its
//! declaration names the trait in `@parts(...)`.

use std::sync::Arc;

use bray_binder::{BindingQueryContext, SymbolQueryProvider};
use bray_compiler_known::ImplementationHook;
use bray_diagnostics::{
    Diagnostic, DiagnosticBag, DiagnosticRelatedLocation, DiagnosticRelatedLocationKind, DiagnosticResult,
};
use bray_source::SourceSpan;
use bray_symbols::{
    AnySymbolId, CheckedConstraintKind, DeclaredPartsImplementation, GenericArgument, GenericOwnerId,
    GenericSubstitutionId, ImplementationCoherenceQuery, ImplementationRequirementKey, ImplementationSelection,
    ImplementationSymbolId, NamedTraitImplementationSymbolId, NamedTypeSymbolId, SemanticReference, SemanticValueStore,
    SemanticValueStoreError, SymbolQueryRequest, TraitApplicationId, TraitSymbolId, TypeData, TypeId, TypeWalk,
};

use super::choice::ConstrainingScope;
use super::coherence::has_overlap;
use super::imported::NeededTrait;
use super::index::ImplementationHeader;
use crate::compilation::Compilation;
use crate::compilation::binder::{self, binding_query_error};
use crate::compilation::generic_constraint::ConstraintEvidence;
use crate::compilation::substitution::open_named_type;
use crate::compilation::type_cycles::TELLING_VERSIONS;
use crate::compilation::type_parts::TypePart;
use crate::fact::{CancellationToken, CompilationFactKey, FactQueryError};

/// The traits that a declaration asks for with `@parts(...)`.
#[derive(Clone, Debug, Default)]
pub(in crate::compilation) struct PartTraits {
    /// The place that asks for copies.
    pub(in crate::compilation) copyable: Option<SourceSpan>,
    /// The other traits. A type of another package has no places.
    pub(in crate::compilation) named: Vec<(TraitSymbolId, Option<SourceSpan>)>,
}

/// The built-in implementation of one trait for every type that gets the trait from its parts. Its one parameter stands
/// for the type, and its constraint on the parameter applies to each part.
#[derive(Clone, Copy, Debug)]
pub(in crate::compilation) struct PartsImplementation {
    pub(super) symbol: ImplementationSymbolId,
    /// The parameter as its own argument.
    identity: GenericSubstitutionId,
    /// What a type implements, in terms of the parameter.
    application: TraitApplicationId,
}

impl PartsImplementation {
    /// Returns the arguments of the implementation for one type.
    fn arguments(
        self,
        values: &SemanticValueStore,
        ty: TypeId,
    ) -> Result<GenericSubstitutionId, SemanticValueStoreError> {
        with_every_argument(values, self.identity, ty)
    }

    /// Returns the requirement that one type implements the trait.
    pub(super) fn requirement(
        self,
        values: &SemanticValueStore,
        ty: TypeId,
    ) -> Result<ImplementationRequirementKey, SemanticValueStoreError> {
        let application = values.substitute_trait_application(self.application, self.arguments(values, ty)?)?;

        Ok(ImplementationRequirementKey::new(ty, application))
    }

    fn satisfaction(
        self,
        values: &SemanticValueStore,
        ty: TypeId,
    ) -> Result<CheckedConstraintKind, SemanticValueStoreError> {
        let requirement = self.requirement(values, ty)?;

        Ok(CheckedConstraintKind::TraitSatisfaction {
            subject: requirement.subject(),
            application: requirement.trait_application(),
        })
    }
}

impl Compilation {
    /// Whether `implementation` is a built-in implementation for types that get its trait from their parts.
    pub(in crate::compilation) fn is_parts_implementation(&self, implementation: AnySymbolId) -> bool {
        self.available_compiler_known_symbols().symbol_implementation(implementation)
            == Some(ImplementationHook::TypeParts)
    }

    /// Whether `@parts(...)` can give a type the trait of an application.
    pub(in crate::compilation) fn is_trait_from_parts(
        &self,
        subject: TypeId,
        application: TraitApplicationId,
        cancellation: &CancellationToken,
    ) -> Result<bool, FactQueryError> {
        let values = self.semantic_value_store()?;
        let definition = values.trait_application_data(application).definition();

        match self.parts_implementation(definition, cancellation)? {
            Some(parts) => Ok(parts.requirement(values, subject)?.trait_application() == application),
            None => Ok(false),
        }
    }

    /// Returns the implementation for the types that get a trait from their parts, if the trait can be had that way.
    pub(in crate::compilation) fn parts_implementation(
        &self,
        definition: TraitSymbolId,
        cancellation: &CancellationToken,
    ) -> Result<Option<PartsImplementation>, FactQueryError> {
        let context = self.binding_context(cancellation)?;
        let values = self.semantic_value_store()?;

        for symbol in self
            .available_compiler_known_symbols()
            .implementation_symbols::<NamedTraitImplementationSymbolId>(ImplementationHook::TypeParts)
            .map(ImplementationSymbolId::from)
        {
            let coherence = context
                .resolve_symbol_query(SymbolQueryRequest::<ImplementationCoherenceQuery>::new(symbol))
                .map_err(binding_query_error)?;

            let application = coherence
                .value()
                .trait_application()
                .expect("a built-in implementation has a trait");

            if values.trait_application_data(application).definition() == definition {
                let owner = GenericOwnerId::try_new(symbol.into_any()).expect("an implementation can be generic");

                return Ok(Some(PartsImplementation {
                    symbol,
                    identity: self.identity_of(owner, cancellation)?,
                    application,
                }));
            }
        }

        Ok(None)
    }

    /// Returns the traits that the declaration of a type asks for with `@parts(...)`.
    pub(in crate::compilation) fn part_traits(
        &self,
        subject: NamedTypeSymbolId,
        cancellation: &CancellationToken,
    ) -> Result<Arc<DiagnosticResult<PartTraits>>, FactQueryError> {
        let cell = self.state.part_traits.cell(subject);

        cell.get_or_compute(
            &self.state.fact_runtime,
            CompilationFactKey::PartTraits(subject),
            cancellation,
            || {
                if self.is_imported_type(subject)? {
                    let representation = self.declared_type_representation_with_cancellation(subject, cancellation)?;

                    let named = representation
                        .value()
                        .parts_implementations()
                        .iter()
                        .map(|implementation| (implementation.definition(), None))
                        .collect();

                    return Ok(Arc::new(DiagnosticResult::without_diagnostics(PartTraits {
                        copyable: None,
                        named,
                    })));
                }

                let mut diagnostics = DiagnosticBag::new();

                let traits = binder::bind_part_traits(&self.binding_context(cancellation)?, subject, &mut diagnostics)
                    .map_err(binding_query_error)?;

                Ok(Arc::new(DiagnosticResult::new(traits, diagnostics)))
            },
        )
        .cloned()
    }

    /// Whether a type gets a trait from its parts: a tuple gets each trait that can be had that way, and another type gets
    /// those that its declaration names.
    pub(in crate::compilation) fn gets_from_parts(
        &self,
        ty: TypeId,
        definition: TraitSymbolId,
        cancellation: &CancellationToken,
    ) -> Result<bool, FactQueryError> {
        Ok(match self.semantic_value_store()?.type_data(ty) {
            TypeData::Tuple(_) => true,
            TypeData::Named { definition: named, .. } => self
                .part_traits(*named, cancellation)?
                .value()
                .named
                .iter()
                .any(|(named, _)| *named == definition),
            _ => false,
        })
    }

    /// Whether a type gets the trait of `implementation`, a built-in implementation for types with parts, from its parts.
    pub(super) fn gets_implementation_from_parts(
        &self,
        implementation: ImplementationSymbolId,
        ty: TypeId,
        cancellation: &CancellationToken,
    ) -> Result<bool, FactQueryError> {
        let definition = self.trait_from_parts(implementation, cancellation)?;

        self.gets_from_parts(ty, definition, cancellation)
    }

    /// Whether the implementation with this header, which fits the form of a type, is for that type.
    pub(in crate::compilation) fn covers_type(
        &self,
        header: &ImplementationHeader,
        ty: TypeId,
        cancellation: &CancellationToken,
    ) -> Result<bool, FactQueryError> {
        Ok(!header.is_for_parts() || self.gets_implementation_from_parts(header.implementation(), ty, cancellation)?)
    }

    /// Returns the trait of a built-in implementation for types with parts.
    fn trait_from_parts(
        &self,
        implementation: ImplementationSymbolId,
        cancellation: &CancellationToken,
    ) -> Result<TraitSymbolId, FactQueryError> {
        Ok(self
            .implemented_traits(cancellation)?
            .value()
            .trait_of(implementation)
            .expect("a built-in implementation has a trait"))
    }

    /// Returns the substitutions under which the constraints of `owner` hold, one for each type that has to meet them
    /// when `owner` is a built-in implementation for types that get its trait from their parts, and `substitution` itself
    /// otherwise.
    ///
    /// The parameter of such an implementation stands for the whole type, such as `T = (u32, string)`. Its constraint
    /// `T: Equatable<T>` means that each element implements `Equatable` of itself, so its substitution for one element
    /// binds the parameter to that element. A struct or a union needs the same of the types that its own arguments decide.
    /// Its other parts were checked where it is declared. While the argument isn't known yet, there are no parts to tell
    /// apart, and `substitution` stands for itself.
    pub(in crate::compilation) fn element_substitutions(
        &self,
        owner: AnySymbolId,
        substitution: GenericSubstitutionId,
        cancellation: &CancellationToken,
    ) -> Result<Vec<GenericSubstitutionId>, FactQueryError> {
        self.substitutions_of_parts(owner, substitution, cancellation, |definition, implemented| {
            Ok(self.parts_conditions(definition, implemented, cancellation)?.to_vec())
        })
    }

    /// Returns the substitutions under which a static guard of `owner` has to hold, one for each part when `owner` is a
    /// built-in implementation for types that get its trait from their parts, and `substitution` itself otherwise.
    pub(in crate::compilation) fn part_substitutions(
        &self,
        owner: AnySymbolId,
        substitution: GenericSubstitutionId,
        cancellation: &CancellationToken,
    ) -> Result<Vec<GenericSubstitutionId>, FactQueryError> {
        self.substitutions_of_parts(owner, substitution, cancellation, |definition, _| {
            let open = self.open_arguments(definition, cancellation)?;
            let fields = self.type_fields(definition, open, cancellation)?;

            Ok(fields.iter().flat_map(|fields| fields.iter()).map(|field| field.ty).collect())
        })
    }

    /// Splits the arguments of a built-in implementation for types that get its trait from their parts. `types_of` tells
    /// which types stand for a struct or a union, in terms of its own parameters.
    fn substitutions_of_parts(
        &self,
        owner: AnySymbolId,
        substitution: GenericSubstitutionId,
        cancellation: &CancellationToken,
        types_of: impl FnOnce(NamedTypeSymbolId, TraitSymbolId) -> Result<Vec<TypeId>, FactQueryError>,
    ) -> Result<Vec<GenericSubstitutionId>, FactQueryError> {
        if !self.is_parts_implementation(owner) {
            return Ok(vec![substitution]);
        }

        let values = self.semantic_value_store()?;

        let whole = whole_type(values, substitution);

        let types = match values.type_data(whole) {
            TypeData::Tuple(elements) => elements.to_vec(),
            TypeData::Named { definition, substitution: arguments } => {
                let implementation = ImplementationSymbolId::try_from_any(owner)
                    .expect("only an implementation is for types with parts");

                let implemented = self.trait_from_parts(implementation, cancellation)?;

                // The substitution is the one for a part already, and the part has its own implementation or none.
                if !self.gets_from_parts(whole, implemented, cancellation)? {
                    return Ok(vec![substitution]);
                }

                types_of(*definition, implemented)?
                    .into_iter()
                    .map(|ty| values.substitute_type(ty, *arguments))
                    .collect::<Result<_, _>>()?
            }
            _ => return Ok(vec![substitution]),
        };

        types
            .into_iter()
            .map(|ty| with_every_argument(values, substitution, ty).map_err(FactQueryError::SemanticValueStore))
            .collect()
    }

    /// Returns the types that have to implement a trait so that a type gets it from its parts, where that depends on the
    /// parameters of the type. A type that its declaration already requires to implement the trait isn't one of them.
    pub(in crate::compilation) fn parts_conditions(
        &self,
        subject: NamedTypeSymbolId,
        definition: TraitSymbolId,
        cancellation: &CancellationToken,
    ) -> Result<Arc<[TypeId]>, FactQueryError> {
        let cell = self.state.parts_conditions.cell((subject, definition));

        cell.get_or_compute(
            &self.state.fact_runtime,
            CompilationFactKey::PartsConditions(subject, definition),
            cancellation,
            || {
                if self.is_imported_type(subject)? {
                    let representation = self.declared_type_representation_with_cancellation(subject, cancellation)?;

                    return Ok(representation
                        .value()
                        .parts_implementations()
                        .iter()
                        .find(|implementation| implementation.definition() == definition)
                        .map_or_else(Arc::default, |implementation| implementation.conditions().into()));
                }

                self.compute_parts_conditions(subject, definition, cancellation).map(Arc::from)
            },
        )
        .cloned()
    }

    /// Follows the implementations that the parts need down to the types that only the arguments of `subject` decide.
    /// The type itself can be among its own parts, as in a list of nodes in a node, and then needs nothing more.
    fn compute_parts_conditions(
        &self,
        subject: NamedTypeSymbolId,
        definition: TraitSymbolId,
        cancellation: &CancellationToken,
    ) -> Result<Vec<TypeId>, FactQueryError> {
        let Some(parts) = self.parts_implementation(definition, cancellation)? else {
            return Ok(Vec::new());
        };

        let values = self.semantic_value_store()?;
        let declared = self.constraints_of_type(subject, cancellation)?;
        let open = open_named_type(&self.binding_context(cancellation)?, subject)?;

        let mut walk = TypeWalk::new(values, [open]);
        let mut conditions = Vec::new();

        while let Some(ty) = walk.next_type() {
            cancellation.check()?;

            // What a type without open parameters needs is checked where the type is declared.
            if !values.is_generic(SemanticReference::Type(ty))
                || walk.repeats(TELLING_VERSIONS)
                || declared.contains(&parts.satisfaction(values, ty)?)
            {
                continue;
            }

            match self.needed_parts(parts, definition, ty, &declared, cancellation)? {
                Some(needed) => walk.add_parts(needed),
                None => conditions.push(ty),
            }
        }

        Ok(conditions)
    }

    /// Returns the types that have to implement the trait so that `ty` does, or nothing when more than that decides it.
    fn needed_parts(
        &self,
        parts: PartsImplementation,
        definition: TraitSymbolId,
        ty: TypeId,
        declared: &[CheckedConstraintKind],
        cancellation: &CancellationToken,
    ) -> Result<Option<Vec<TypeId>>, FactQueryError> {
        let values = self.semantic_value_store()?;

        if let TypeData::Named { definition: named, substitution } = values.type_data(ty)
            && self.gets_from_parts(ty, definition, cancellation)?
        {
            let fields = self.type_fields(*named, *substitution, cancellation)?;

            return Ok(Some(
                fields.iter().flat_map(|fields| fields.iter()).map(|field| field.ty).collect(),
            ));
        }

        if matches!(
            values.type_data(ty),
            TypeData::TypeParameter(_) | TypeData::ContextualSelf(_) | TypeData::TypeValuedMemberProjection { .. }
        ) {
            return Ok(None);
        }

        let requirement = parts.requirement(values, ty)?;
        let candidates = self.implementation_candidate_set_result_with_cancellation(requirement, cancellation)?;

        let [candidate] = candidates.value().candidates() else {
            return Ok(None);
        };

        let owner = values.generic_substitution_data(candidate.substitution()).owner();

        let mut needed = Vec::new();
        let mut known = declared.to_vec();

        for required in self
            .constraint_requirements(owner, candidate.substitution(), cancellation)?
            .value()
            .iter()
            .map(|requirement| requirement.required)
        {
            if parts.requirement(values, required.subject())? == required {
                needed.push(required.subject());
                known.push(parts.satisfaction(values, required.subject())?);
            }
        }

        // The implementation can also have constraints of other kinds.
        let selection = self.implementation_selection_with_constraint_evidence(requirement, &known, cancellation)?;

        Ok(matches!(selection.value(), ImplementationSelection::Selected(_)).then_some(needed))
    }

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

        let mut known = self.constraints_of_type(subject, cancellation)?;

        for condition in self.parts_conditions(subject, definition, cancellation)?.iter().copied() {
            let application = parts.requirement(values, condition)?.trait_application();

            // The check of the fields reports a condition that no use can meet.
            if !self.is_never_implemented(condition, application, cancellation)? {
                known.push(parts.satisfaction(values, condition)?);
            }
        }

        let mut requirements = Vec::with_capacity(fields.len());
        let mut diagnostics = DiagnosticBag::new();

        for field in fields.iter() {
            let requirement = parts.requirement(values, field.ty)?;

            if values.type_has_error(field.ty) {
                requirements.push(requirement.trait_application());

                continue;
            }

            if !known.contains(&parts.satisfaction(values, field.ty)?) {
                let selection =
                    self.implementation_selection_with_constraint_evidence(requirement, &known, cancellation)?;

                // The overlap of several implementations has its own error.
                if !matches!(selection.value(), ImplementationSelection::Selected(_))
                    && !has_overlap(selection.diagnostics())
                {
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
                self.stated_requirement(requirement, Some(scope), cancellation)?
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

    /// Returns what other packages have to know about the traits that a type gets from its parts.
    pub(in crate::compilation) fn exported_parts_implementations(
        &self,
        subject: NamedTypeSymbolId,
        cancellation: &CancellationToken,
    ) -> Result<Vec<DeclaredPartsImplementation>, FactQueryError> {
        self.part_traits(subject, cancellation)?
            .value()
            .named
            .iter()
            .map(|(definition, _)| {
                Ok(DeclaredPartsImplementation::new(
                    *definition,
                    self.parts_conditions(subject, *definition, cancellation)?.iter().copied(),
                    self.parts_requirements(subject, *definition, cancellation)?
                        .value()
                        .iter()
                        .copied(),
                ))
            })
            .collect()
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

    /// Returns the place that asks for a trait from the parts of a type of this package.
    fn part_trait_span(
        &self,
        subject: NamedTypeSymbolId,
        definition: TraitSymbolId,
        cancellation: &CancellationToken,
    ) -> Result<Option<SourceSpan>, FactQueryError> {
        Ok(self
            .part_traits(subject, cancellation)?
            .value()
            .named
            .iter()
            .find(|(named, _)| *named == definition)
            .and_then(|(_, span)| *span))
    }

    /// Returns what the parts of a struct or a union implement for the arguments of `implementation`, the instance of a
    /// built-in implementation for types that get its trait from their parts. The arguments also say which
    /// implementations satisfy the conditions of the type.
    pub(super) fn instantiated_parts_requirements(
        &self,
        implementation: GenericSubstitutionId,
        definition: TraitSymbolId,
        cancellation: &CancellationToken,
    ) -> Result<DiagnosticResult<Vec<ImplementationRequirementKey>>, FactQueryError> {
        let values = self.semantic_value_store()?;

        let TypeData::Named { definition: subject, substitution } =
            *values.type_data(whole_type(values, implementation))
        else {
            panic!("only a struct or a union has fields: {implementation:?}");
        };

        let requirements = self.parts_requirements(subject, definition, cancellation)?;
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

    /// Returns what the declaration of a type says about its parameters.
    fn constraints_of_type(
        &self,
        subject: NamedTypeSymbolId,
        cancellation: &CancellationToken,
    ) -> Result<Vec<CheckedConstraintKind>, FactQueryError> {
        let owner = GenericOwnerId::try_new(subject.into_any()).expect("a named type can be generic");

        self.declared_constraints([owner.into()], cancellation)
    }

    /// Returns the parameters of a type as its own arguments.
    fn open_arguments(
        &self,
        subject: NamedTypeSymbolId,
        cancellation: &CancellationToken,
    ) -> Result<GenericSubstitutionId, FactQueryError> {
        let open = open_named_type(&self.binding_context(cancellation)?, subject)?;

        let TypeData::Named { substitution, .. } = self.semantic_value_store()?.type_data(open) else {
            panic!("the type of {subject:?} is a named type");
        };

        Ok(*substitution)
    }

    fn is_imported_type(&self, subject: NamedTypeSymbolId) -> Result<bool, FactQueryError> {
        Ok(self.symbol_graph()?.symbol_key(subject.into_any()).is_none())
    }
}

/// Returns the type that the arguments of a built-in implementation for types with parts stand for. The substitution of
/// a member also binds the trait's parameters, and they name the same type.
pub(super) fn whole_type(values: &SemanticValueStore, substitution: GenericSubstitutionId) -> TypeId {
    let data = values.generic_substitution_data(substitution);

    let mut arguments = data.bindings().iter().map(|binding| binding.argument());

    let Some(GenericArgument::Type(whole)) = arguments.next() else {
        panic!("the parameter of an implementation for types with parts is a type: {data:?}");
    };

    assert!(
        arguments.all(|argument| argument == GenericArgument::Type(whole)),
        "every parameter of an implementation for types with parts names the same type: {data:?}"
    );

    whole
}

fn with_every_argument(
    values: &SemanticValueStore,
    substitution: GenericSubstitutionId,
    ty: TypeId,
) -> Result<GenericSubstitutionId, SemanticValueStoreError> {
    let data = values.generic_substitution_data(substitution);

    let replaced = data
        .with_arguments(data.bindings().iter().map(|_| GenericArgument::Type(ty)))
        .unwrap_or_else(|cause| panic!("the arguments of a part keep the shape of {data:?}: {cause:?}"));

    values.intern_generic_substitution(replaced)
}
