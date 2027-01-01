use bray_checker::{TypeNormalizer, representation_type_for_context};
use bray_compiler_known::RepresentationRole;
use bray_symbols::{
    GenericParameterSymbolId, GenericSubstitutionId, IdMap, ImplementationRequirementKey, ImplementationSymbolId,
    SemanticReference, TraitApplicationId, TypeId,
};

use super::super::ImplementationHeader;
use super::error::implementation_match_query_error;
use super::header::{HeaderMatch, HeaderTypes, match_header};
use crate::compilation::Compilation;
use crate::compilation::type_cycles::named_type_members;
use crate::fact::{CancellationToken, FactQueryError};

impl Compilation {
    /// Returns the substitution under which an implementation header gives the subject and the trait application, or
    /// nothing when the implementation is for other types.
    pub(in crate::compilation::implementation) fn match_implementation_header(
        &self,
        header: &ImplementationHeader,
        subject: TypeId,
        trait_application: TraitApplicationId,
        cancellation: &CancellationToken,
    ) -> Result<Option<GenericSubstitutionId>, FactQueryError> {
        let matched = self.match_header_types(
            header.implementation(),
            header.parameters(),
            HeaderTypes {
                subject: header.subject(),
                trait_application: Some(header.trait_application()),
            },
            HeaderTypes {
                subject,
                trait_application: Some(trait_application),
            },
            cancellation,
        )?;

        Ok(matched.substitution())
    }

    /// Returns the substitution under which the subject of an implementation is the actual type, or nothing when the
    /// implementation is for other types.
    pub(in crate::compilation) fn match_implementation_subject(
        &self,
        implementation: ImplementationSymbolId,
        parameters: &[GenericParameterSymbolId],
        pattern: TypeId,
        actual: TypeId,
        cancellation: &CancellationToken,
    ) -> Result<Option<GenericSubstitutionId>, FactQueryError> {
        let matched = self.match_header_types(
            implementation,
            parameters,
            HeaderTypes { subject: pattern, trait_application: None },
            HeaderTypes { subject: actual, trait_application: None },
            cancellation,
        )?;

        Ok(matched.substitution())
    }

    /// Whether a constant without a value leaves open if the subject of an implementation is the actual type. The source
    /// of that constant reports why it has none.
    pub(in crate::compilation) fn implementation_subject_is_unknown(
        &self,
        implementation: ImplementationSymbolId,
        parameters: &[GenericParameterSymbolId],
        pattern: TypeId,
        actual: TypeId,
        cancellation: &CancellationToken,
    ) -> Result<bool, FactQueryError> {
        let matched = self.match_header_types(
            implementation,
            parameters,
            HeaderTypes { subject: pattern, trait_application: None },
            HeaderTypes { subject: actual, trait_application: None },
            cancellation,
        )?;

        Ok(matches!(matched, HeaderMatch::NeedsValues(_)))
    }

    /// Matches a header and gives the parameter for a part, which the header doesn't name, the whole type.
    fn match_header_types(
        &self,
        implementation: ImplementationSymbolId,
        parameters: &[GenericParameterSymbolId],
        pattern: HeaderTypes,
        actual: HeaderTypes,
        cancellation: &CancellationToken,
    ) -> Result<HeaderMatch, FactQueryError> {
        if !self.is_parts_implementation(implementation.into_any(), cancellation)? {
            return self.match_named_header_types(implementation, parameters, pattern, actual, cancellation);
        }

        let Some(parts) = self.as_parts_implementation(implementation, cancellation)? else {
            return Ok(HeaderMatch::Differs);
        };

        if !self.gets_implementation_from_parts(parts, actual.subject, cancellation)? {
            return Ok(HeaderMatch::Differs);
        }

        let matched = self.match_named_header_types(implementation, parameters, pattern, actual, cancellation)?;

        let HeaderMatch::Applies(substitution) = matched else {
            return Ok(matched);
        };

        parts
            .with_part(self.semantic_value_store()?, substitution, actual.subject)
            .map(HeaderMatch::Applies)
            .map_err(FactQueryError::SemanticValueStore)
    }

    fn match_named_header_types(
        &self,
        implementation: ImplementationSymbolId,
        parameters: &[GenericParameterSymbolId],
        pattern: HeaderTypes,
        actual: HeaderTypes,
        cancellation: &CancellationToken,
    ) -> Result<HeaderMatch, FactQueryError> {
        let values = self.semantic_value_store()?;

        let usize =
            representation_type_for_context(&self.checker_context(cancellation)?, RepresentationRole::ScalarUsize);

        let match_error = |error| implementation_match_query_error(implementation, error);

        let matched = |pattern, actual, known| {
            match_header(implementation, parameters, [pattern, actual], known, values, usize).map_err(match_error)
        };

        let (pattern, first) = match matched(pattern, actual, None)? {
            HeaderMatch::NeedsChoices => {
                let Some(stated) = self.stated_header_types(implementation, pattern, cancellation)? else {
                    return Ok(HeaderMatch::Differs);
                };

                (stated, matched(stated, actual, None)?)
            }
            first => (pattern, first),
        };

        let known = match first {
            HeaderMatch::NeedsValues(known) => known,
            decided => return Ok(decided),
        };

        // Evaluation can itself look for implementations, so it waits until only the values can decide.
        let substitution = known.substitution(implementation, parameters, values).map_err(match_error)?;

        let pattern = pattern
            .substituted(substitution, values)
            .map_err(FactQueryError::SemanticValueStore)?;

        let (Some(pattern), Some(actual)) = (
            self.evaluated_header_types(pattern, cancellation)?,
            self.evaluated_header_types(actual, cancellation)?,
        ) else {
            return Ok(HeaderMatch::NeedsValues(known));
        };

        matched(pattern, actual, Some(known))
    }

    /// Returns the types of a header with what satisfies their constraints, or nothing for a header of another package,
    /// which already states it. Few uses need it, and finding it can need other implementations.
    fn stated_header_types(
        &self,
        implementation: ImplementationSymbolId,
        types: HeaderTypes,
        cancellation: &CancellationToken,
    ) -> Result<Option<HeaderTypes>, FactQueryError> {
        let Some(mut stating) = self.stating_map(implementation.into_any(), cancellation)? else {
            return Ok(None);
        };

        Ok(Some(HeaderTypes {
            subject: stating.ty(&types.subject)?,
            trait_application: types
                .trait_application
                .map(|application| stating.trait_application(&application))
                .transpose()?,
        }))
    }

    /// Returns a header whose constants have their values. A header with a constant that can't be evaluated stays as it
    /// is, because the declaration reports that.
    pub(in crate::compilation::implementation) fn evaluated_implementation_header(
        &self,
        header: &ImplementationHeader,
        cancellation: &CancellationToken,
    ) -> Result<ImplementationHeader, FactQueryError> {
        let types = HeaderTypes {
            subject: header.subject(),
            trait_application: Some(header.trait_application()),
        };

        let types = self.evaluated_header_types(types, cancellation)?.unwrap_or(types);

        Ok(header.with_application(types.subject, types.trait_application.unwrap_or(header.trait_application())))
    }

    /// Returns what an implementation provides with the values of the type members in its header.
    pub(in crate::compilation::implementation) fn evaluated_requirement(
        &self,
        requirement: ImplementationRequirementKey,
        cancellation: &CancellationToken,
    ) -> Result<ImplementationRequirementKey, FactQueryError> {
        let values = self.semantic_value_store()?;

        let names_members = [
            SemanticReference::Type(requirement.subject()),
            SemanticReference::TraitApplication(requirement.trait_application()),
        ]
        .into_iter()
        .any(|reference| !named_type_members(values, reference).is_empty());

        if !names_members {
            return Ok(requirement);
        }

        let types = HeaderTypes {
            subject: requirement.subject(),
            trait_application: Some(requirement.trait_application()),
        };

        let evaluated = self.evaluated_header_types(types, cancellation)?.unwrap_or(types);

        Ok(ImplementationRequirementKey::new(
            evaluated.subject,
            evaluated.trait_application.unwrap_or(requirement.trait_application()),
        ))
    }

    /// Returns the types with the values of their constants and type members, or nothing when one has none. That is also
    /// the case for a type member that needs the implementation that is being matched.
    fn evaluated_header_types(
        &self,
        types: HeaderTypes,
        cancellation: &CancellationToken,
    ) -> Result<Option<HeaderTypes>, FactQueryError> {
        let context = self.checker_context(cancellation)?;
        let mut normalizer = TypeNormalizer::new(&context, None);

        let evaluated = normalizer
            .normalize_type(types.subject)
            .and_then(|subject| {
                let trait_application = types
                    .trait_application
                    .map(|application| normalizer.normalize_trait_application(application))
                    .transpose()?;

                Ok(HeaderTypes { subject, trait_application })
            })
            .map_err(FactQueryError::from);

        match evaluated {
            Ok(types) => Ok((!normalizer.take_diagnostics().has_errors()).then_some(types)),
            Err(FactQueryError::Cycle(_)) => Ok(None),
            Err(error) => Err(error),
        }
    }
}
