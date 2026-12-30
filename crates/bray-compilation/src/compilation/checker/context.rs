use std::sync::{Arc, OnceLock};

use bray_binder::{BindingQueryContext, BindingQueryError, SymbolQueryErrorProvider, SymbolQueryProvider};
use bray_bound_tree::BoundUnitKey;
use bray_checker::{
    CheckerOutcome, CheckerRequestContext, CheckerSemanticQueryProvider, CheckerSource, DefaultTargetValidityChecker,
    TargetValidity, TargetValidityChecker, TargetValidityContext, TargetValidityRequest,
};
use bray_declarations::SyntaxAnchor;
use bray_diagnostics::{DiagnosticBag, DiagnosticResult};
use bray_symbols::{
    CheckedConstraintKind, GenericOwnerId, IdMap, ImplementationInstanceId, ImplementationRequirementKey,
    SelfTypeContext, SemanticReference, SymbolQueryContract, SymbolQueryRequest, TraitSymbolId,
    TraitTypeMemberSymbolId, TypeData, TypeId,
};
use bray_target::TargetProfile;

use crate::compilation::Compilation;
use crate::compilation::binder::{CompilationBindingContext, symbol_ancestry};
use crate::compilation::generic_constraint::{enclosing_header_type_constraints, generic_constraint_scope};
use crate::compilation::implementation::{
    TypeValuedMemberResolution, fulfilled_member_type, implementation_fulfillments,
};
use crate::fact::{CancellationToken, FactQueryError};

pub(super) type CheckerQueryError = bray_checker::CheckerQueryError<FactQueryError>;
pub(super) type CheckerQueryResult<T> = bray_checker::CheckerQueryResult<T, FactQueryError>;

pub(in crate::compilation) struct CompilationCheckerContext<'compilation> {
    pub(super) binding_context: CompilationBindingContext<'compilation>,
    pub(super) implementation_witnesses: Arc<[ImplementationInstanceId]>,
    pub(super) type_equalities: DiagnosticResult<Vec<(TypeId, TypeId)>>,
    /// The unit that the context is for, whose surroundings say something about generic parameters.
    pub(super) unit: Option<BoundUnitKey>,
    /// The constraints that hold where the context is used. A context for a unit looks them up on demand.
    known_constraints: OnceLock<Vec<CheckedConstraintKind>>,
}

impl<'compilation> CompilationCheckerContext<'compilation> {
    pub(in crate::compilation) fn new(binding_context: CompilationBindingContext<'compilation>) -> Self {
        Self {
            binding_context,
            implementation_witnesses: Arc::from([]),
            type_equalities: DiagnosticResult::new(Vec::new(), DiagnosticBag::new()),
            unit: None,
            known_constraints: OnceLock::new(),
        }
    }

    pub(in crate::compilation) fn with_implementation_witnesses(
        mut self,
        witnesses: impl IntoIterator<Item = ImplementationInstanceId>,
    ) -> Self {
        self.implementation_witnesses = witnesses.into_iter().collect::<Vec<_>>().into();

        self
    }

    /// Returns the type that an implementation gives for a type member of its trait.
    pub(super) fn member_type_of(
        &self,
        instance: ImplementationInstanceId,
        member: TraitTypeMemberSymbolId,
        diagnostics: &mut DiagnosticBag,
    ) -> CheckerQueryResult<Option<TypeId>> {
        let data = self.semantic_values().implementation_instance_data(instance);

        let fulfillments =
            implementation_fulfillments(&self.binding_context, data.definition()).map_err(checker_query_error)?;

        let resolved = fulfilled_member_type(&self.binding_context, fulfillments.types, member, diagnostics)
            .map_err(checker_query_error)?;

        let mut ty = match resolved {
            TypeValuedMemberResolution::Resolved(ty) => ty,
            TypeValuedMemberResolution::Invalid | TypeValuedMemberResolution::Deferred => {
                return Ok(None);
            }
        };

        if !self.semantic_values().is_generic(SemanticReference::Type(ty)) {
            return Ok(Some(ty));
        }

        // The arguments replace what `Self` stands for too.
        let context = SelfTypeContext::Implementation(data.definition());

        let written = self
            .semantic_values()
            .intern_type(TypeData::ContextualSelf(context))
            .map_err(|error| checker_query_error(FactQueryError::SemanticValueStore(error)))?;

        let subject = self
            .binding_context
            .compilation()
            .self_subject(written, self.binding_context.cancellation())
            .map_err(checker_query_error)?;

        ty = self
            .semantic_values()
            .substitute_contextual_self(ty, context, subject)
            .map_err(|error| checker_query_error(FactQueryError::SemanticValueStore(error)))?;

        let states_implementations = !self
            .semantic_values()
            .generic_substitution_data(data.substitution())
            .choices()
            .is_empty();

        if states_implementations && !self.semantic_values().type_is_normal(ty) {
            let compilation = self.binding_context.compilation();

            // With the arguments, two constraints can ask for the same requirement and state different implementations.
            if let Some(mut stating) = compilation
                .stating_map(data.definition().into_any(), self.binding_context.cancellation())
                .map_err(checker_query_error)?
            {
                ty = stating.ty(&ty).map_err(checker_query_error)?;
            }
        }

        let ty = self
            .semantic_values()
            .substitute_type(ty, data.substitution())
            .map_err(|error| checker_query_error(FactQueryError::SemanticValueStore(error)))?;

        Ok(Some(ty))
    }

    pub(in crate::compilation) fn with_type_constraints(
        mut self,
        constraints: &[bray_symbols::CheckedConstraint],
    ) -> Self {
        let equalities = constraints
            .iter()
            .filter_map(|constraint| constraint.type_equality_requirement())
            .collect();

        self.type_equalities = DiagnosticResult::new(equalities, DiagnosticBag::new());

        self.known_constraints =
            OnceLock::from(constraints.iter().map(|constraint| constraint.kind()).collect::<Vec<_>>());

        self
    }

    pub(in crate::compilation) fn with_contextual_self(
        mut self,
        binding: Option<(bray_symbols::SelfTypeContext, TypeId)>,
    ) -> Result<Self, FactQueryError> {
        if let Some((context, subject)) = binding {
            let contextual = self
                .binding_context
                .semantic_values()
                .intern_type(bray_symbols::TypeData::ContextualSelf(context))?;

            let (mut equalities, diagnostics) = self.type_equalities.into_parts();

            equalities.push((contextual, subject));
            self.type_equalities = DiagnosticResult::new(equalities, diagnostics);
        }

        Ok(self)
    }

    pub(in crate::compilation) const fn binding_context(&self) -> &CompilationBindingContext<'compilation> {
        &self.binding_context
    }

    pub(in crate::compilation) fn symbols(&self) -> &bray_symbols::SymbolGraph {
        self.binding_context.symbols()
    }

    pub(super) fn matching_implementation_witness(
        &self,
        requirement: ImplementationRequirementKey,
        witnesses: &[ImplementationInstanceId],
    ) -> CheckerQueryResult<Option<ImplementationInstanceId>> {
        let selected = crate::compilation::implementation::matching_implementation_witness(
            &self.binding_context,
            requirement,
            witnesses,
        )
        .map_err(checker_query_error)?;

        match selected {
            Some(witness) => Ok(Some(witness)),
            None => crate::compilation::implementation::matching_implementation_witness(
                &self.binding_context,
                requirement,
                &self.implementation_witnesses,
            )
            .map_err(checker_query_error),
        }
    }

    pub(super) fn statically_establishes_copyability(
        &self,
        context: &bray_checker::SemanticUnitContext,
        ty: TypeId,
    ) -> CheckerQueryResult<bool> {
        let copyable_key = bray_compiler_known::CompilerKnownDeclarationKey::try_new("Copyable").unwrap_or_else(|| panic!("statically_establishes_copyability requires retained checked input: bray_compiler_known::CompilerKnownDeclarationKey::try_new(\"Copyable\"), ty: {ty:?}"));

        let copyable = self
            .available_compiler_known_symbols()
            .declaration_symbol::<TraitSymbolId>(&copyable_key).unwrap_or_else(|| panic!("statically_establishes_copyability requires retained checked input: self .available_compiler_known_symbols() .declaration_symbol::<TraitSymbolId>(&copyable_key), ty: {ty:?}"));

        self.states_copyability(self.surrounding_type_constraints(context.key())?, copyable, ty)
    }

    /// Returns the constraints that hold where the context is used, for a decision that needs them.
    pub(super) fn known_constraints(&self) -> CheckerQueryResult<&[CheckedConstraintKind]> {
        if let Some(known) = self.known_constraints.get() {
            return Ok(known);
        }

        let known = match &self.unit {
            Some(unit) => self.surrounding_type_constraints(unit)?,
            None => Vec::new(),
        };

        Ok(self.known_constraints.get_or_init(|| known))
    }

    /// Returns what the declarations around a unit state about types, as far as the unit can rely on it.
    fn surrounding_type_constraints(&self, key: &BoundUnitKey) -> CheckerQueryResult<Vec<CheckedConstraintKind>> {
        let declaration = self
            .symbols()
            .symbol_for_key(key.declared_owner())
            .expect("a checked unit retains its declaration");

        let mut found = Vec::new();

        for owner in symbol_ancestry(self.symbols(), declaration)
            .into_iter()
            .filter_map(GenericOwnerId::try_new)
        {
            let scope = generic_constraint_scope(&self.binding_context, key, owner).map_err(checker_query_error)?;

            if *scope.value() == bray_checker::GenericConstraintScope::Unavailable {
                continue;
            }

            let constraints = self
                .binding_context
                .resolve_symbol_query(SymbolQueryRequest::<bray_symbols::GenericTypeConstraintsQuery>::new(owner))
                .map_err(checker_binder_error)?;

            // A declaration with errors was reported where it is written.
            if !constraints.diagnostics().has_errors() {
                found.extend(constraints.value().constraints().iter().map(|constraint| constraint.kind()));
            }
        }

        found.extend(
            enclosing_header_type_constraints(&self.binding_context, declaration).map_err(checker_query_error)?,
        );

        Ok(found)
    }

    fn states_copyability(
        &self,
        constraints: impl IntoIterator<Item = CheckedConstraintKind>,
        copyable: TraitSymbolId,
        ty: TypeId,
    ) -> CheckerQueryResult<bool> {
        let mut normalizer = bray_checker::TypeNormalizer::new(self, None);

        for constraint in constraints {
            let CheckedConstraintKind::TraitSatisfaction { subject, application } = constraint else {
                continue;
            };

            let application = self.binding_context.semantic_values().trait_application_data(application);

            if application.definition() != copyable {
                continue;
            }

            if subject == ty || normalizer.normalize_type(subject)? == normalizer.normalize_type(ty)? {
                return Ok(true);
            }
        }

        Ok(false)
    }
}

pub(in crate::compilation) fn checker_query_error(error: FactQueryError) -> CheckerQueryError {
    match error {
        FactQueryError::Cancelled => CheckerQueryError::Cancelled,
        error => CheckerQueryError::Upstream(error),
    }
}

struct CompilationTargetValidityContext<'compilation> {
    compilation: &'compilation Compilation,
    cancellation: &'compilation CancellationToken,
}

impl TargetValidityContext for CompilationTargetValidityContext<'_> {
    fn selected_target(&self) -> &TargetProfile {
        self.compilation.selected_target().profile()
    }

    fn source(&self, anchor: SyntaxAnchor) -> CheckerSource<'_> {
        checker_source(self.compilation, anchor)
    }

    fn cancellation(&self) -> &dyn bray_base::Cancellation {
        self.cancellation
    }
}

pub(super) fn checker_source(compilation: &Compilation, anchor: SyntaxAnchor) -> CheckerSource<'_> {
    let source = compilation.anchor_source(anchor);

    CheckerSource::new(source, anchor.text_range(source))
}

pub(in crate::compilation) fn checker_binder_error(error: BindingQueryError<FactQueryError>) -> CheckerQueryError {
    match crate::compilation::binder::binding_query_error(error) {
        FactQueryError::Cancelled => CheckerQueryError::Cancelled,
        error => CheckerQueryError::Upstream(error),
    }
}

impl<'compilation, C> CheckerSemanticQueryProvider<C> for CompilationCheckerContext<'compilation>
where
    C: SymbolQueryContract,
    CompilationBindingContext<'compilation>:
        SymbolQueryErrorProvider<UpstreamError = FactQueryError> + SymbolQueryProvider<C>,
{
    fn resolve_symbol_query(
        &self,
        request: SymbolQueryRequest<C>,
    ) -> CheckerQueryResult<Arc<bray_diagnostics::DiagnosticResult<<C as bray_symbols::SymbolQueryContract>::Value>>>
    {
        self.binding_context.resolve_symbol_query(request).map_err(checker_binder_error)
    }
}

impl Compilation {
    /// Returns whether the selected target meets one requirement, with a diagnostic if it doesn't.
    pub(in crate::compilation) fn target_validity(
        &self,
        request: &TargetValidityRequest,
        cancellation: &CancellationToken,
    ) -> Result<DiagnosticResult<TargetValidity>, FactQueryError> {
        let context = CompilationTargetValidityContext { compilation: self, cancellation };

        checker_result(DefaultTargetValidityChecker.check_target_validity(&context, request))
    }

    pub(in crate::compilation) fn checker_context<'compilation>(
        &'compilation self,
        cancellation: &'compilation CancellationToken,
    ) -> Result<CompilationCheckerContext<'compilation>, FactQueryError> {
        let binding_context = self.binding_context(cancellation)?;

        Ok(CompilationCheckerContext::new(binding_context))
    }

    pub(in crate::compilation) fn checker_context_for<'compilation>(
        &'compilation self,
        key: &BoundUnitKey,
        cancellation: &'compilation CancellationToken,
    ) -> Result<CompilationCheckerContext<'compilation>, FactQueryError> {
        let binding_context = self.binding_context_for(key, cancellation)?;

        let type_equalities = crate::compilation::generic_constraint::lexical_type_equalities(&binding_context, key)?;

        let mut context = CompilationCheckerContext::new(binding_context);

        context.type_equalities = type_equalities;
        context.unit = Some(key.clone());

        Ok(context)
    }
}

pub(in crate::compilation) fn checker_result<T, Upstream>(
    outcome: CheckerOutcome<T, Upstream>,
) -> Result<DiagnosticResult<T>, FactQueryError>
where
    Upstream: Into<FactQueryError>,
{
    match outcome {
        CheckerOutcome::Complete(result) => Ok(result),
        CheckerOutcome::Cancelled => Err(FactQueryError::Cancelled),
        CheckerOutcome::UpstreamFailure(error) => Err(error.into()),
    }
}

#[cfg(test)]
mod tests {
    use bray_checker::semantic_unit_context;
    use bray_checker::{
        CheckerRequestContext, CheckerUnitView, TargetValidity, TargetValidityRequest, TargetValidityRequirement,
    };
    use bray_compiler_known::RepresentationRole;
    use bray_diagnostics::DiagnosticKind;
    use bray_symbols::{CallableSignatureQuery, CallableSymbolId, SymbolOrigin, SymbolQueryRequest};

    use super::{Compilation, checker_query_error, checker_result};
    use crate::fact::FactQueryError;
    use crate::test_support::{compilation, source_callable_body_key};

    #[test]
    fn checker_boundaries_preserve_exact_compilation_failures() {
        let error = FactQueryError::SymbolCapacity { index: 7 };

        assert_eq!(
            checker_query_error(error.clone()),
            bray_checker::CheckerQueryError::Upstream(error.clone()),
        );

        assert_eq!(
            checker_result::<(), _>(bray_checker::CheckerOutcome::UpstreamFailure(error.clone())),
            Err(error),
        );
    }

    #[test]
    fn contexts_resolve_only_the_source_range_named_by_a_bound_anchor() {
        let compilation = callable_compilation();
        let key = source_callable_body_key(&compilation);

        let context = match compilation.checker_context_for(&key, &compilation.state.cancellation) {
            Ok(context) => context,
            Err(error) => panic!("checker context must be available: {error:?}"),
        };

        let anchor = key.source();

        let source = context.source(anchor);

        let span = source.span();

        assert_eq!(span.source_id(), anchor.source_id());
        assert_eq!(span, anchor.span());

        let Some(snapshot) = compilation.source(span.source_id()) else {
            panic!("test compilation must retain its source");
        };

        assert_eq!(snapshot.text_slice(span.resolve(snapshot).range()), Some(source.text()));
        assert_ne!(source.text(), snapshot.text());
    }

    #[test]
    fn contexts_supply_typed_symbol_semantics_without_origin_specific_apis() {
        let compilation = callable_compilation();
        let key = source_callable_body_key(&compilation);

        let context = match compilation.checker_context_for(&key, &compilation.state.cancellation) {
            Ok(context) => context,
            Err(error) => panic!("checker context must be available: {error:?}"),
        };

        let bound = match compilation.bound_unit(key.clone()) {
            Ok(bound) => bound,
            Err(error) => panic!("bound unit must be available: {error:?}"),
        };

        let entry = semantic_unit_context(context.symbols(), bound.value());

        let request = CheckerUnitView::new(bound.value(), &entry, &context);

        let graph = match compilation.symbol_graph() {
            Ok(graph) => graph,
            Err(error) => panic!("symbol graph must be available: {error:?}"),
        };

        let source_functions = graph
            .functions()
            .iter()
            .filter(|function| function.origin() == SymbolOrigin::Source)
            .collect::<Vec<_>>();

        let [function] = source_functions.as_slice() else {
            panic!("test source must contain one function");
        };

        let signature_request =
            SymbolQueryRequest::<CallableSignatureQuery>::new(CallableSymbolId::from(function.id()));

        let signature = request.resolve_symbol_query(signature_request);

        assert!(signature.is_ok());
    }

    #[test]
    fn unconditional_target_validity_does_not_read_its_source() {
        let source = source_callable_body_key(&callable_compilation()).source();

        // Reading the text of the function fails in a source without it.
        let compilation = compilation("");

        let request = TargetValidityRequest::new(
            source,
            TargetValidityRequirement::Representation(RepresentationRole::ScalarI32),
        );

        let validity = match compilation.target_validity(&request, &compilation.state.cancellation) {
            Ok(result) => result,
            Err(error) => panic!("unconditional target validity must be available: {error:?}"),
        };

        assert_eq!(*validity.value(), TargetValidity::Valid);
        assert!(validity.diagnostics().is_empty());
    }

    #[test]
    fn an_unavailable_representation_is_reported_at_its_source() {
        let compilation = callable_compilation();
        let source = source_callable_body_key(&compilation).source();

        let request = TargetValidityRequest::new(
            source,
            TargetValidityRequirement::Representation(RepresentationRole::ScalarR16),
        );

        let validity = match compilation.target_validity(&request, &compilation.state.cancellation) {
            Ok(result) => result,
            Err(error) => panic!("target validity must be available: {error:?}"),
        };

        let diagnostic = bray_testing::single_diagnostic(validity.diagnostics());

        assert_eq!(*validity.value(), TargetValidity::Invalid);

        assert_eq!(diagnostic.kind(), DiagnosticKind::CheckingTargetRepresentationUnavailable);

        assert_eq!(diagnostic.primary_span(), Some(source.span()));
    }

    fn callable_compilation() -> Compilation {
        compilation(
            r#"module app;
func main()
{
}
"#,
        )
    }
}
