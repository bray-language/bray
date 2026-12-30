//! Uses of generic declarations whose generic arguments the declaration can't work with.
//!
//! A generic declaration can compute a constant from its parameters, as in `[u8; 1 / N]`, or hold a value of a type
//! parameter. Its own check can't tell whether the constant has a value or the type has a fixed size, so the place that
//! gives the arguments reports the failure.

use bray_bound_tree::{
    BoundExpression, BoundExpressionId, BoundUnit, CheckedExpressionSemantics, DeclaredValueTypeTemplates,
    SemanticSelection,
};
use bray_checker::{CheckerRequestContext, TypeNormalizer};
use bray_diagnostics::{
    Diagnostic, DiagnosticBag, DiagnosticLabel, DiagnosticLabelKind, DiagnosticRelatedLocation,
    DiagnosticRelatedLocationKind,
};
use bray_source::SourceSpan;
use bray_symbols::{CallableInstanceData, GenericSubstitutionId, ImplementationRequirementKey, TypeId};
use hashbrown::HashSet;

use super::application::{applied_declaration, type_applications};
use super::instantiation::span_of;
use super::use_needs::{FailedUse, generic_callable_use};
use crate::compilation::Compilation;
use crate::compilation::checker::CompilationCheckerContext;
use crate::compilation::lowering::selected_invocations;
use crate::fact::{CancellationToken, FactQueryError, GenericUse};

/// Searches generic declarations for what fails for the arguments that a use gives them.
pub(in crate::compilation) struct FailedUseSearch<'compilation> {
    compilation: &'compilation Compilation,
    cancellation: &'compilation CancellationToken,
    checker: CompilationCheckerContext<'compilation>,
    /// What the search has reached. None of it fails, except while the search follows one use.
    reached: HashSet<GenericUse>,
    /// The arguments that lead to the code being searched. A declaration can apply itself to ever larger arguments.
    applied: Vec<GenericSubstitutionId>,
}

type Search = Result<Result<(), FailedUse>, FactQueryError>;

impl<'compilation> FailedUseSearch<'compilation> {
    pub(in crate::compilation) fn new(
        compilation: &'compilation Compilation,
        cancellation: &'compilation CancellationToken,
    ) -> Result<Self, FactQueryError> {
        Ok(Self {
            compilation,
            cancellation,
            checker: compilation.checker_context(cancellation)?,
            reached: HashSet::new(),
            applied: Vec::new(),
        })
    }

    /// Reports the first failure for the arguments that `types` give.
    pub(super) fn report_types(
        &mut self,
        types: impl IntoIterator<Item = TypeId>,
        span: SourceSpan,
        diagnostics: &mut DiagnosticBag,
    ) -> Result<bool, FactQueryError> {
        let found = types
            .into_iter()
            .map(|ty| {
                let ty = self.compilation.applied_type(ty, self.cancellation)?;

                self.search_type(ty)
            })
            .find(|found| !matches!(found, Ok(Ok(()))));

        self.report(found.unwrap_or(Ok(Ok(()))), span, diagnostics)
    }

    /// Returns whether something fails for the arguments that `types` give.
    fn finds_failure(&mut self, types: impl IntoIterator<Item = TypeId>) -> Result<bool, FactQueryError> {
        for ty in types {
            let found = self.search_type(ty);

            if self.finish(found)?.is_some() {
                return Ok(true);
            }
        }

        Ok(false)
    }

    fn report(
        &mut self,
        found: Search,
        span: SourceSpan,
        diagnostics: &mut DiagnosticBag,
    ) -> Result<bool, FactQueryError> {
        let Some(failed) = self.finish(found)? else {
            return Ok(false);
        };

        let (mut diagnostic, needed, written_at) = match failed {
            FailedUse::Reported => return Ok(true),
            FailedUse::Constant { diagnostic, written_at } => (
                failed_constant_diagnostic(span, &diagnostic),
                DiagnosticRelatedLocationKind::ConstantWithoutValue,
                written_at,
            ),
            FailedUse::Unsized { problem, written_at } => (
                bray_checker::invalid_stored_type_diagnostic(span, problem),
                DiagnosticRelatedLocationKind::FixedSizeNeeded,
                written_at,
            ),
        };

        if let Some(written_at) = written_at {
            diagnostic = diagnostic.with_related_location(DiagnosticRelatedLocation::new(needed, written_at));
        }

        diagnostics.add(diagnostic);

        Ok(true)
    }

    /// Returns what a search found. After a failure, the search forgets what it has reached, which has an error somewhere.
    fn finish(&mut self, found: Search) -> Result<Option<FailedUse>, FactQueryError> {
        let failed = match found {
            Ok(Ok(())) => return Ok(None),
            Ok(Err(failed)) => Some(failed),
            // A constant that needs itself is reported where it is written.
            Err(FactQueryError::Cycle(_)) => None,
            Err(error) => return Err(error),
        };

        self.reached.clear();
        self.applied.clear();

        Ok(failed)
    }

    /// Searches the declarations of the types that `ty` applies. Arguments that depend on generic parameters can already
    /// be wrong for every value of the parameters, as in `Cell<[T]>`.
    fn search_type(&mut self, ty: TypeId) -> Search {
        for application in type_applications(self.checker.semantic_values(), ty) {
            if let Err(failed) = self.search_use(GenericUse::Type(application))? {
                return Ok(Err(failed));
            }
        }

        Ok(Ok(()))
    }

    /// Searches what a call runs for the arguments that it gives.
    fn search_call(
        &mut self,
        callable: CallableInstanceData,
        dispatch: Option<ImplementationRequirementKey>,
    ) -> Search {
        let mut normalizer = TypeNormalizer::new(&self.checker, None);

        let substitution = normalizer
            .normalize_substitution(callable.substitution())
            .map_err(FactQueryError::from)?;

        // An argument without a value has its own error.
        if normalizer.take_diagnostics().has_errors() {
            return Ok(Err(FailedUse::Reported));
        }

        let callable = CallableInstanceData::new(callable.definition(), substitution);

        match generic_callable_use(&self.checker, callable, dispatch)? {
            Some(used) => self.search_use(used),
            None => Ok(Ok(())),
        }
    }

    /// Searches one use and what it needs, unless its arguments only grow from the ones that lead to it.
    fn search_use(&mut self, used: GenericUse) -> Search {
        self.cancellation.check()?;

        if self.reached.contains(&used) {
            return Ok(Ok(()));
        }

        let substitution = match used {
            GenericUse::Type(ty) => {
                let (_, substitution) = applied_declaration(self.checker.semantic_values(), ty)
                    .expect("a use of a type applies a declaration");

                substitution
            }
            GenericUse::Callable(callable, _) => callable.substitution(),
        };

        if self.compilation.grows_from_any(substitution, &self.applied)? {
            return Ok(Ok(()));
        }

        self.reached.insert(used);

        let needs = self.compilation.use_needs(used, self.cancellation)?;

        self.applied.push(substitution);

        for needed in needs.uses() {
            let found = self.search_use(needed.used)?;

            if let Err(failed) = found {
                return Ok(Err(if needed.is_written {
                    FailedUse::Reported
                } else {
                    failed
                }));
            }
        }

        self.applied.pop();

        // The search owns the failure that it reports, and only a search that finds one copies it.
        Ok(needs.failed().cloned().map_or(Ok(()), Err))
    }
}

impl Compilation {
    /// Reports what fails in generic declarations for the generic arguments that a unit gives them.
    pub(in crate::compilation) fn failed_use_diagnostics(
        &self,
        bound: &BoundUnit,
        declared: &DeclaredValueTypeTemplates,
        semantics: &CheckedExpressionSemantics,
        cancellation: &CancellationToken,
    ) -> Result<DiagnosticBag, FactQueryError> {
        let mut search = FailedUseSearch::new(self, cancellation)?;
        let mut diagnostics = DiagnosticBag::new();

        for (template, span) in self.written_types(bound, declared) {
            let ty = self.resolve_declared_type(template, cancellation)?;

            search.report_types(ty, span, &mut diagnostics)?;
        }

        for (expression, node) in bound.tree().expressions() {
            let span = span_of(node.origin().source_anchor());
            let types = self.applied_expression_types(bound, semantics, expression, node, cancellation)?;

            if search.report_types(types, span, &mut diagnostics)? {
                continue;
            }

            let Some(selection) = semantics.selections().expression(expression) else {
                continue;
            };

            let operands = typed_operands(bound, node)
                .into_iter()
                .filter_map(|operand| semantics.types().expression(operand))
                .map(|ty| ty.ty());

            // The place that gives an operand its type reports what fails for the type.
            if search.finds_failure(operands)? {
                continue;
            }

            for (callable, dispatch) in selected_callables(selection) {
                // An open call is checked where its arguments become concrete.
                let found = search.search_call(callable, dispatch);

                if search.report(found, span, &mut diagnostics)? {
                    break;
                }
            }
        }

        Ok(diagnostics)
    }
}

/// Returns the operands of an operation whose types the operation can't decide. A call can decide the types of its
/// arguments, but not of its receiver.
fn typed_operands(bound: &BoundUnit, node: &BoundExpression) -> Vec<BoundExpressionId> {
    let BoundExpression::Call(call) = node else {
        return node.child_expressions().collect();
    };

    match bound.view().expression(call.callee()) {
        Some(BoundExpression::MemberAccess(member)) => vec![member.receiver()],
        _ => Vec::new(),
    }
}

/// Reports at `span` what is wrong with a constant expression of a generic declaration.
fn failed_constant_diagnostic(span: SourceSpan, failed: &Diagnostic) -> Diagnostic {
    let mut diagnostic = Diagnostic::new(failed.kind(), failed.severity())
        .with_primary_span(span)
        .with_label(DiagnosticLabel::primary(DiagnosticLabelKind::InvalidConstantExpression, span));

    for argument in failed.args() {
        diagnostic = diagnostic.with_arg(argument.clone());
    }

    for note in failed.notes() {
        diagnostic = diagnostic.with_note(note.clone());
    }

    for location in failed.related_locations() {
        diagnostic = diagnostic.with_related_location(location.clone());
    }

    diagnostic
}

/// Returns the callables that an expression runs. A call through a constraint has the requirement that selects the
/// implementation.
pub(in crate::compilation) fn selected_callables(
    selection: &SemanticSelection,
) -> Vec<(CallableInstanceData, Option<ImplementationRequirementKey>)> {
    let mut callables = Vec::new();

    selected_invocations(selection, &mut callables);

    callables
        .into_iter()
        .map(|invocation| (invocation.callable, invocation.constraint))
        .collect()
}
