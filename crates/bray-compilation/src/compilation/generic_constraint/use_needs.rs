//! What a generic declaration needs for the arguments of one use.
//!
//! Every function that uses the same declaration with the same arguments needs the same, so each use is worked out once.

use std::sync::Arc;

use bray_binder::SymbolQueryProvider;
use bray_checker::{CheckerRequestContext, TypeNormalizer};
use bray_diagnostics::{Diagnostic, DiagnosticBag, DiagnosticStoredTypeProblem};
use bray_source::SourceSpan;
use bray_symbols::{
    AnySymbolId, CallableInstanceData, CallableSignatureQuery, GenericConstraintObligationKey, GenericNeed,
    GenericOwnerId, GenericSubstitutionId, ImplementationRequirementKey, NamedTypeSymbolId, ProofOutcome,
    SelfTypeContext, SymbolQueryRequest, TypeAssociatedLifecycleSlot, TypeExpressionTemplate, TypeId,
};
use hashbrown::HashSet;

use super::application::{applied_declaration, type_applications};
use super::condition::KnownConditions;
use super::instantiation::storage_members;
use crate::compilation::Compilation;
use crate::compilation::binder::binding_query_error;
use crate::compilation::checker::CompilationCheckerContext;
use crate::fact::{CancellationToken, CompilationFactKey, FactQueryError, GenericUse};

/// Why a generic declaration can't work with the generic arguments that a use gives it.
///
/// `written_at` is the code of the generic declaration that needs something else, unless another package has it.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum FailedUse {
    /// It depends on something that has an error of its own.
    Reported,
    /// The arguments give a constant expression no value.
    Constant {
        diagnostic: Diagnostic,
        written_at: Option<SourceSpan>,
    },
    /// The arguments make a slice or a trait view of a type whose values the declaration holds.
    Unsized {
        problem: DiagnosticStoredTypeProblem,
        written_at: Option<SourceSpan>,
    },
}

/// What one use needs, in the order in which a search follows it.
#[derive(Debug, PartialEq)]
pub(in crate::compilation) struct UseNeeds {
    uses: Box<[NeededUse]>,
    /// What fails in the declaration itself, after everything in `uses`.
    failed: Option<FailedUse>,
}

impl UseNeeds {
    pub(super) fn uses(&self) -> &[NeededUse] {
        &self.uses
    }

    pub(super) fn failed(&self) -> Option<&FailedUse> {
        self.failed.as_ref()
    }
}

/// Another use that a use needs.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(super) struct NeededUse {
    pub(super) used: GenericUse,
    /// Whether this is a type as the declaration writes it, which has its own error there when it fails.
    pub(super) is_written: bool,
}

impl Compilation {
    /// Returns what a generic declaration needs for the arguments of one use.
    pub(super) fn use_needs(
        &self,
        used: GenericUse,
        cancellation: &CancellationToken,
    ) -> Result<Arc<UseNeeds>, FactQueryError> {
        let cell = self.state.use_needs.cell(used);

        let needs = cell.get_or_compute(
            &self.state.fact_runtime,
            CompilationFactKey::UseNeeds(used),
            cancellation,
            || {
                let mut collector = NeedCollector::new(self, cancellation)?;

                let failed = match used {
                    GenericUse::Type(ty) => collector.add_type_needs(ty)?,
                    GenericUse::Callable(callable, contextual_self) => {
                        collector.add_callable_needs(callable, contextual_self)?
                    }
                }
                .err();

                Ok(Arc::new(UseNeeds { uses: collector.uses.into(), failed }))
            },
        )?;

        Ok(Arc::clone(needs))
    }
}

/// Returns the use that a call makes of a callable, or of what an implementation has for it when the call goes through
/// `dispatch`. Returns `None` when nothing in the callable depends on the call, or the call is still open.
pub(super) fn generic_callable_use(
    checker: &CompilationCheckerContext<'_>,
    callable: CallableInstanceData,
    dispatch: Option<ImplementationRequirementKey>,
) -> Result<Option<GenericUse>, FactQueryError> {
    let values = checker.semantic_values();

    let (callable, contextual_self) = match dispatch {
        Some(requirement) if values.type_is_concrete(requirement.subject()) => {
            let member = values
                .intern_callable_instance(callable)
                .map_err(FactQueryError::SemanticValueStore)?;

            let selected = checker
                .witness_callable(member, requirement, &[])
                .map_err(FactQueryError::from)?;

            let Some((callable, context, _)) = selected else {
                return Ok(None);
            };

            (callable, Some((context, requirement.subject())))
        }
        Some(_) => return Ok(None),
        None => (callable, None),
    };

    // A declaration without parameters is checked on its own, but the body of a trait depends on `Self`.
    let is_generic = matches!(contextual_self, Some((SelfTypeContext::Trait(_), _)))
        || !values.generic_substitution_data(callable.substitution()).bindings().is_empty();

    let is_concrete = values.substitution_is_concrete(callable.substitution());

    Ok((is_generic && is_concrete).then_some(GenericUse::Callable(callable, contextual_self)))
}

/// What stands for the generic parameters of a declaration, and for `Self` in the body of a trait.
#[derive(Clone, Copy)]
struct Arguments {
    substitution: GenericSubstitutionId,
    contextual_self: Option<(SelfTypeContext, TypeId)>,
}

/// Whether everything so far can work with the arguments.
type Added<T = ()> = Result<Result<T, FailedUse>, FactQueryError>;

/// Collects the needs of one use up to the first thing that fails.
struct NeedCollector<'compilation> {
    compilation: &'compilation Compilation,
    cancellation: &'compilation CancellationToken,
    checker: CompilationCheckerContext<'compilation>,
    uses: Vec<NeededUse>,
    known: HashSet<NeededUse>,
}

impl<'compilation> NeedCollector<'compilation> {
    fn new(
        compilation: &'compilation Compilation,
        cancellation: &'compilation CancellationToken,
    ) -> Result<Self, FactQueryError> {
        Ok(Self {
            compilation,
            cancellation,
            checker: compilation.checker_context(cancellation)?,
            uses: Vec::new(),
            known: HashSet::new(),
        })
    }

    fn add_use(&mut self, used: GenericUse, is_written: bool) {
        let needed = NeededUse { used, is_written };

        if self.known.insert(needed) {
            self.uses.push(needed);
        }
    }

    fn add_type(&mut self, ty: TypeId, is_written: bool) {
        for application in type_applications(self.checker.semantic_values(), ty) {
            self.add_use(GenericUse::Type(application), is_written);
        }
    }

    fn add_callable(
        &mut self,
        callable: CallableInstanceData,
        dispatch: Option<ImplementationRequirementKey>,
    ) -> Result<(), FactQueryError> {
        if let Some(used) = generic_callable_use(&self.checker, callable, dispatch)? {
            self.add_use(used, false);
        }

        Ok(())
    }

    /// Adds what a struct or a union needs. The arguments themselves are uses of their own.
    fn add_type_needs(&mut self, ty: TypeId) -> Added {
        let values = self.checker.semantic_values();

        let (declaration, substitution) = applied_declaration(values, ty).expect("the type applies a declaration");

        let owner = GenericOwnerId::try_new(declaration).expect("a named type or trait owns its constraints");

        let satisfied = self.compilation.generic_constraint_satisfaction_with_cancellation(
            GenericConstraintObligationKey::new(owner, substitution),
            self.cancellation,
        )?;

        // Arguments that the `with(...)` clause doesn't allow have an error already.
        if *satisfied.value() != ProofOutcome::Proven {
            return Ok(Ok(()));
        }

        let (AnySymbolId::Struct(_) | AnySymbolId::Union(_)) = declaration else {
            return Ok(Ok(()));
        };

        let definition = NamedTypeSymbolId::try_from_any(declaration).expect("a struct or a union is a named type");

        let arguments = Arguments { substitution, contextual_self: None };

        if let Err(failed) = self.add_fields(definition, arguments)? {
            return Ok(Err(failed));
        }

        if self.checker.semantic_values().type_is_concrete(ty) {
            self.add_lifecycle(ty)?;
        }

        Ok(Ok(()))
    }

    /// Adds what the signature and the body of a callable need.
    fn add_callable_needs(
        &mut self,
        callable: CallableInstanceData,
        contextual_self: Option<(SelfTypeContext, TypeId)>,
    ) -> Added {
        let arguments = Arguments {
            substitution: callable.substitution(),
            contextual_self,
        };

        if let Err(failed) = self.add_signature(callable, arguments)? {
            return Ok(Err(failed));
        }

        let needs = self.compilation.generic_needs(callable.definition(), self.cancellation)?;

        for (need, written_at) in needs.iter() {
            if let Err(failed) = self.add_need(need, *written_at, arguments)? {
                return Ok(Err(failed));
            }
        }

        Ok(Ok(()))
    }

    /// Adds what runs at the end of a value of a type.
    fn add_lifecycle(&mut self, ty: TypeId) -> Result<(), FactQueryError> {
        for slot in [
            TypeAssociatedLifecycleSlot::Finalizer,
            TypeAssociatedLifecycleSlot::Destructor,
        ] {
            let selected = self.compilation.selected_lifecycle_signature(
                ty,
                slot,
                &KnownConditions::default(),
                self.cancellation,
            )?;

            if let Some((callable, _)) = selected.value() {
                self.add_callable(*callable, None)?;
            }
        }

        Ok(())
    }

    fn add_fields(&mut self, definition: NamedTypeSymbolId, arguments: Arguments) -> Added {
        let representation = self
            .compilation
            .declared_type_representation_with_cancellation(definition, self.cancellation)?;

        for (field, template) in storage_members(representation.value().storage()) {
            let written_at = match field {
                Some(field) => self.compilation.written_type_span(field)?,
                None => None,
            };

            if let Err(failed) = self.add_written_type(template, written_at, arguments)? {
                return Ok(Err(failed));
            }
        }

        Ok(Ok(()))
    }

    fn add_written_type(
        &mut self,
        template: &TypeExpressionTemplate,
        written_at: Option<SourceSpan>,
        arguments: Arguments,
    ) -> Added {
        match self.compilation.resolve_declared_type(template, self.cancellation)? {
            Some(ty) => self.add_value_type(ty, written_at, arguments),
            None => Ok(Ok(())),
        }
    }

    /// Adds a type of a generic declaration that holds, takes or gives values of the type.
    fn add_value_type(&mut self, ty: TypeId, written_at: Option<SourceSpan>, arguments: Arguments) -> Added {
        let ty = match self.given_type(ty, written_at, arguments)? {
            Ok(Some(ty)) => ty,
            Ok(None) => return Ok(Ok(())),
            Err(failed) => return Ok(Err(failed)),
        };

        if let Some(problem) = bray_checker::stored_type_problem(self.checker.semantic_values(), ty) {
            return Ok(Err(FailedUse::Unsized { problem, written_at }));
        }

        self.add_type(ty, false);

        Ok(Ok(()))
    }

    /// Adds a type of a generic declaration, which can be the type of a place that holds no value of its own.
    fn add_open_type(&mut self, ty: TypeId, written_at: Option<SourceSpan>, arguments: Arguments) -> Added {
        match self.given_type(ty, written_at, arguments)? {
            Ok(Some(ty)) => self.add_type(ty, false),
            Ok(None) => {}
            Err(failed) => return Ok(Err(failed)),
        }

        Ok(Ok(()))
    }

    /// Returns what a type of a generic declaration is for the given arguments, or `None` for a type without generic
    /// parameters, which was checked where it is written.
    fn given_type(
        &mut self,
        ty: TypeId,
        written_at: Option<SourceSpan>,
        arguments: Arguments,
    ) -> Added<Option<TypeId>> {
        if self.checker.semantic_values().type_is_concrete(ty) {
            return Ok(Ok(None));
        }

        self.add_type(ty, true);

        let values = self.checker.semantic_values();

        let mut ty = values
            .substitute_type(ty, arguments.substitution)
            .map_err(FactQueryError::SemanticValueStore)?;

        if let Some((context, subject)) = arguments.contextual_self {
            ty = values
                .substitute_contextual_self(ty, context, subject)
                .map_err(FactQueryError::SemanticValueStore)?;
        }

        let mut normalizer = TypeNormalizer::new(&self.checker, Some(arguments.substitution));
        let ty = normalizer.normalize_type(ty).map_err(FactQueryError::from)?;

        if let Some(failed) = first_failure(&normalizer.take_diagnostics(), written_at) {
            return Ok(Err(failed));
        }

        Ok(Ok(Some(ty)))
    }

    fn add_signature(&mut self, callable: CallableInstanceData, arguments: Arguments) -> Added {
        let symbol = callable.definition().callable_symbol();

        let signature = self
            .compilation
            .binding_context(self.cancellation)?
            .resolve_symbol_query(SymbolQueryRequest::<CallableSignatureQuery>::new(symbol))
            .map_err(binding_query_error)?;

        if signature.diagnostics().has_errors() {
            return Ok(Ok(()));
        }

        let signature = signature.value();

        let parameters = signature
            .parameter_type_templates(self.checker.semantic_values())
            .expect("a checked signature has a callable type with one type for each parameter");

        let written = signature
            .parameters()
            .iter()
            .map(|parameter| AnySymbolId::from(*parameter))
            .zip(&parameters)
            .chain([(symbol.into_any(), signature.result())]);

        for (symbol, template) in written {
            let written_at = self.compilation.written_type_span(symbol)?;

            if let Err(failed) = self.add_written_type(template, written_at, arguments)? {
                return Ok(Err(failed));
            }
        }

        Ok(Ok(()))
    }

    /// Adds something that a body needs from its generic arguments.
    fn add_need(&mut self, need: &GenericNeed, written_at: Option<SourceSpan>, arguments: Arguments) -> Added {
        match need {
            GenericNeed::FixedSize(ty) => self.add_value_type(*ty, written_at, arguments),
            GenericNeed::Type(ty) => self.add_open_type(*ty, written_at, arguments),
            GenericNeed::Constant { term, ty } => {
                let diagnostics = self.compilation.instantiated_constant_diagnostics(
                    *term,
                    *ty,
                    written_at,
                    arguments.substitution,
                    arguments.contextual_self,
                    self.cancellation,
                )?;

                Ok(first_failure(&diagnostics, written_at).map_or(Ok(()), Err))
            }
            GenericNeed::Call { callable, dispatch } => {
                let callable = *self.checker.semantic_values().callable_instance_data(*callable);

                self.add_open_call(callable, *dispatch, written_at, arguments)
            }
        }
    }

    /// Adds what a call in a generic declaration runs for the given arguments.
    fn add_open_call(
        &mut self,
        callable: CallableInstanceData,
        requirement: Option<ImplementationRequirementKey>,
        written_at: Option<SourceSpan>,
        arguments: Arguments,
    ) -> Added {
        let values = self.checker.semantic_values();

        let mut substitution = values
            .substitute_generic_substitution(callable.substitution(), arguments.substitution)
            .map_err(FactQueryError::SemanticValueStore)?;

        if let Some((context, subject)) = arguments.contextual_self {
            substitution = values
                .substitute_contextual_self_in_substitution(substitution, context, subject)
                .map_err(FactQueryError::SemanticValueStore)?;
        }

        let mut normalizer = TypeNormalizer::new(&self.checker, Some(arguments.substitution));

        let substitution = normalizer.normalize_substitution(substitution).map_err(FactQueryError::from)?;

        if let Some(failed) = first_failure(&normalizer.take_diagnostics(), written_at) {
            return Ok(Err(failed));
        }

        let callable = CallableInstanceData::new(callable.definition(), substitution);

        let Some(requirement) = requirement else {
            self.add_callable(callable, None)?;

            return Ok(Ok(()));
        };

        let mut subject = values
            .substitute_type(requirement.subject(), arguments.substitution)
            .map_err(FactQueryError::SemanticValueStore)?;

        let mut application = values
            .substitute_trait_application(requirement.trait_application(), arguments.substitution)
            .map_err(FactQueryError::SemanticValueStore)?;

        if let Some((context, replacement)) = arguments.contextual_self {
            subject = values
                .substitute_contextual_self(subject, context, replacement)
                .map_err(FactQueryError::SemanticValueStore)?;

            application = values
                .substitute_contextual_self_in_application(application, context, replacement)
                .map_err(FactQueryError::SemanticValueStore)?;
        }

        self.add_callable(callable, Some(ImplementationRequirementKey::new(subject, application)))?;

        Ok(Ok(()))
    }
}

/// Returns the first error among the errors of evaluating the constant expressions written at `written_at`.
fn first_failure(diagnostics: &DiagnosticBag, written_at: Option<SourceSpan>) -> Option<FailedUse> {
    diagnostics.errors().next().map(|diagnostic| match diagnostic.primary_span() {
        // The place belongs to another constant, which the expression names.
        Some(span) if Some(span) != written_at => FailedUse::Reported,
        // The report outlives the evaluation that found the error.
        _ => FailedUse::Constant { diagnostic: diagnostic.clone(), written_at },
    })
}
