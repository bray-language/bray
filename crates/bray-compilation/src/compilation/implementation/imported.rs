use bray_binder::{BindingQueryContext, can_access_symbol};
use bray_symbols::{
    ImplementationInstanceData, ImplementationInstanceId, ImplementationRequirementKey, ImplementationSymbolId,
    MemberLookupResult, NameAccess, NamedTraitImplementationSymbolId, ProofOutcome, SymbolKey, SymbolName,
    TraitApplicationId, TraitSymbolId, TypeId,
};

use super::index::ImplementationHeader;
use crate::compilation::Compilation;
use crate::compilation::binder::{CompilationBindingContext, binding_query_error, imported_implementation};
use crate::compilation::generic_constraint::ConstraintEvidence;
use crate::fact::FactQueryError;

/// The trait that a use needs an implementation of.
#[derive(Clone, Copy, Debug)]
pub(in crate::compilation) enum NeededTrait<'name> {
    Application(TraitApplicationId),
    /// Any trait with a callable member of this name.
    WithMember(&'name SymbolName),
}

/// An implementation of another package that fits a type, although no `using` declaration names it.
#[derive(Clone, Copy, Debug)]
pub(in crate::compilation) struct UnimportedImplementation {
    pub(in crate::compilation) implementation: ImplementationSymbolId,
    pub(in crate::compilation) instance: ImplementationInstanceId,
    pub(in crate::compilation) subject: TypeId,
}

impl Compilation {
    /// Returns the header of an implementation from another package, or nothing for an implementation of this one or an
    /// implementation without a trait.
    pub(super) fn imported_implementation_header(
        &self,
        context: &CompilationBindingContext<'_>,
        key: &SymbolKey,
        implementation: ImplementationSymbolId,
    ) -> Result<Option<ImplementationHeader>, FactQueryError> {
        let symbol = implementation.into_any();

        let Some(address) = context.imported_semantic_address(symbol).map_err(binding_query_error)? else {
            return Ok(None);
        };

        let imported = imported_implementation(context, address).map_err(binding_query_error)?;

        let Some(trait_application) = imported.value().trait_application() else {
            return Ok(None);
        };

        // The header keeps the key, the template and the diagnostics longer than the query results. All share their
        // contents.
        Ok(Some(
            ImplementationHeader::new(
                key.clone(),
                implementation,
                imported.value().subject().ty(),
                trait_application,
                imported.value().generic().clone(),
                imported.value().target_dependencies().iter().cloned(),
                imported.diagnostics().clone(),
            )
            .for_parts(self.is_parts_implementation(symbol, context.cancellation())?),
        ))
    }

    /// Returns the first implementation in key order that a `using` declaration could bring in for one of the subjects.
    /// `evidence` are the constraints that hold at the use.
    ///
    /// This looks at every implementation of every dependency, so only an error asks for it.
    pub(in crate::compilation) fn unimported_implementation(
        &self,
        context: &CompilationBindingContext<'_>,
        subjects: &[TypeId],
        needed: NeededTrait<'_>,
        evidence: ConstraintEvidence<'_>,
    ) -> Result<Option<UnimportedImplementation>, FactQueryError> {
        let values = context.semantic_values();
        let imported = context.imported_symbols().map_err(binding_query_error)?;

        let is_needed = |definition: TraitSymbolId| match needed {
            NeededTrait::Application(application) => {
                Ok(values.trait_application_data(application).definition() == definition)
            }
            NeededTrait::WithMember(name) => Ok(matches!(
                context.lookup_member(definition.into(), name.as_str()).map_err(binding_query_error)?,
                MemberLookupResult::Found(member)
                    if can_access_symbol(Some(context.symbols()), imported, member, NameAccess::Public)
            )),
        };

        self.find_unimported(context, is_needed, |header| {
            for &subject in subjects {
                if let Some(instance) = self.applicable_instance(context, header, subject, needed, evidence)? {
                    return Ok(Some(UnimportedImplementation {
                        implementation: header.implementation(),
                        instance,
                        subject,
                    }));
                }
            }

            Ok(None)
        })
    }

    /// Returns the implementation with `@parts` of a trait that a `using` declaration could bring in.
    pub(in crate::compilation) fn unimported_parts_implementation(
        &self,
        context: &CompilationBindingContext<'_>,
        definition: TraitSymbolId,
    ) -> Result<Option<ImplementationSymbolId>, FactQueryError> {
        self.find_unimported(
            context,
            |candidate| Ok(candidate == definition),
            |header| Ok(header.is_for_parts().then(|| header.implementation())),
        )
    }

    /// Returns what `choose` finds first among the implementations of a trait that don't participate, in key order.
    fn find_unimported<T>(
        &self,
        context: &CompilationBindingContext<'_>,
        mut is_needed: impl FnMut(TraitSymbolId) -> Result<bool, FactQueryError>,
        mut choose: impl FnMut(&ImplementationHeader) -> Result<Option<T>, FactQueryError>,
    ) -> Result<Option<T>, FactQueryError> {
        let cancellation = context.cancellation();

        let Some(imported) = context.imported_symbols().map_err(binding_query_error)? else {
            return Ok(None);
        };

        let values = context.semantic_values();
        let participation = self.participating_implementations(cancellation)?;
        let participating = participation.value().identities();

        for record in imported.records::<NamedTraitImplementationSymbolId>() {
            cancellation.check()?;

            let implementation = ImplementationSymbolId::from(record.id());

            if participating.contains(&implementation)
                || !can_access_symbol(
                    Some(context.symbols()),
                    Some(imported),
                    implementation.into_any(),
                    NameAccess::Public,
                )
            {
                continue;
            }

            let Some(header) = self.imported_implementation_header(context, record.key(), implementation)? else {
                continue;
            };

            let definition = values.trait_application_data(header.trait_application()).definition();

            if !is_needed(definition)? || self.target_dependency_mismatch(header.target_dependencies())?.is_some() {
                continue;
            }

            if let Some(found) = choose(&header)? {
                return Ok(Some(found));
            }
        }

        Ok(None)
    }

    /// Returns the instance of an implementation that gives a type the trait that a use needs, if its constraints hold.
    fn applicable_instance(
        &self,
        context: &CompilationBindingContext<'_>,
        header: &ImplementationHeader,
        subject: TypeId,
        needed: NeededTrait<'_>,
        evidence: ConstraintEvidence<'_>,
    ) -> Result<Option<ImplementationInstanceId>, FactQueryError> {
        let cancellation = context.cancellation();

        let matched = match needed {
            NeededTrait::Application(application) => self
                .match_implementation_header(header, subject, application, cancellation)?
                .map(|substitution| (application, substitution)),
            NeededTrait::WithMember(_) => self
                .match_implementation_subject(
                    header.implementation(),
                    header.parameters(),
                    header.subject(),
                    subject,
                    cancellation,
                )?
                .map(|substitution| {
                    context
                        .semantic_values()
                        .substitute_trait_application(header.trait_application(), substitution)
                        .map(|application| (application, substitution))
                })
                .transpose()
                .map_err(FactQueryError::SemanticValueStore)?,
        };

        let Some((application, substitution)) = matched else {
            return Ok(None);
        };

        let requirement = ImplementationRequirementKey::new(subject, application);
        let candidates = super::query::candidate_set(requirement, &[(header, substitution)]);

        let [candidate] = candidates.candidates() else {
            panic!("one matching header gives one candidate: {candidates:?}");
        };

        // Another error already says what is wrong when a constraint can't be decided.
        let outcome = self.implementation_candidate_constraint_outcome_with_evidence(
            candidate,
            evidence,
            cancellation,
            &mut bray_diagnostics::DiagnosticBag::new(),
        )?;

        if outcome != ProofOutcome::Proven {
            return Ok(None);
        }

        context
            .semantic_values()
            .intern_implementation_instance(ImplementationInstanceData::new(
                candidate.implementation(),
                candidate.substitution(),
            ))
            .map(Some)
            .map_err(FactQueryError::SemanticValueStore)
    }
}
