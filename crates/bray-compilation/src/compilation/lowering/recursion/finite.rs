//! Whether the cursors that promise to end do.

use std::collections::BTreeSet;

use bray_bound_tree::{BoundUnitKey, BoundUnitKind};
use bray_checker::flow::{CursorMeasures, RemainingFunction, endless_return};
use bray_declarations::SyntaxAnchor;
use bray_diagnostics::{
    Diagnostic, DiagnosticArg, DiagnosticBag, DiagnosticKind, DiagnosticLabel, DiagnosticLabelKind, DiagnosticNote,
    DiagnosticNoteKind, DiagnosticRelatedLocation, DiagnosticRelatedLocationKind, SeverityKind,
};
use bray_ir::{MirCallTarget, MirOperationId, MirOperationKind, MirUnit};
use bray_lowering::EndCalls;
use bray_source::SourceSpan;
use bray_symbols::{
    AnySymbolId, CheckedConstraintKind, GenericOwnerId, GenericSubstitutionId, ImplementationInstanceData,
    ImplementationSelection, TraitCallableMemberSymbolId, TypeId,
};

use super::super::super::Compilation;
use super::super::super::binder::visible_generic_parameters;
use super::super::super::implementation::{
    ImplementationHeader, fulfilled_callable, implementation_fulfillments, implementation_requirement,
    selected_callable,
};
use super::super::super::substitution::identity_substitution;
use super::super::clauses::source_span;
use super::super::elaboration::BodyAnalysis;
use super::super::limited::BodyScope;
use super::super::proofs::ProofUse;
use crate::fact::{CancellationToken, FactQueryError};

/// An implementation of `FiniteIterator`, and the implementation of `Iterator` that it speaks of.
#[derive(Clone, Copy)]
struct CursorPromise<'a> {
    header: &'a ImplementationHeader,
    /// The constraints of the implementation.
    evidence: &'a [CheckedConstraintKind],
    /// The arguments that the implementation of `Iterator` gets for its generic parameters.
    iterator: GenericSubstitutionId,
}

/// What a function that moves a cursor breaks, with where it returns then.
enum BrokenCursorPromise {
    /// It can give elements without getting closer to the end, or move the end away. The label says which.
    Ends(SourceSpan, DiagnosticLabelKind),
    /// It doesn't follow what the function at the second place says about how many elements are left.
    Counts(SourceSpan, SourceSpan),
}

/// A function that moves a cursor, with its body and the calls there that take elements from another cursor that ends.
struct CursorFunction {
    key: BoundUnitKey,
    unit: MirUnit,
    steps: BTreeSet<MirOperationId>,
}

impl Compilation {
    /// Returns the errors for the implementations of `FiniteIterator` in this package whose cursors may not end.
    pub(in crate::compilation) fn finite_iterator_errors(
        &self,
        cancellation: &CancellationToken,
    ) -> Result<DiagnosticBag, FactQueryError> {
        let finite = self.finite_iterator_trait()?;
        let mut errors = DiagnosticBag::new();

        for (header, span) in self.declared_implementations(finite, cancellation)? {
            if let Some(error) = self.finite_iterator_error(&header, span, cancellation)? {
                errors.add(error);
            }
        }

        Ok(errors)
    }

    /// Returns the error for an implementation of `FiniteIterator`, declared at `span`, whose cursor may not end.
    fn finite_iterator_error(
        &self,
        header: &ImplementationHeader,
        span: SourceSpan,
        cancellation: &CancellationToken,
    ) -> Result<Option<Diagnostic>, FactQueryError> {
        let values = self.semantic_value_store()?;
        let binding_context = self.binding_context(cancellation)?;

        let protocol = self.iteration_protocol()?;

        // The cursor needs an `Iterator` implementation wherever it implements `FiniteIterator`, which all the
        // constraints of the implementation show.
        let evidence = self
            .implementation_constraints(header, cancellation)?
            .into_iter()
            .map(|constraint| constraint.kind())
            .collect::<Vec<_>>();

        let requirement = implementation_requirement(values, header.subject(), protocol.iterator_trait(), [], [])?;
        let selection = self.implementation_selection_with_constraint_evidence(requirement, &evidence, cancellation)?;

        let ImplementationSelection::Selected(witness) = selection.value() else {
            let checker = self.checker_context(cancellation)?;
            let subject = bray_checker::diagnostic_type(&checker, header.subject()).map_err(FactQueryError::from)?;

            return Ok(Some(
                Diagnostic::new(DiagnosticKind::CheckingFiniteIteratorWithoutIterator, SeverityKind::Error)
                    .with_arg(DiagnosticArg::actual_type(subject))
                    .with_primary_span(span)
                    .with_label(DiagnosticLabel::primary(
                        DiagnosticLabelKind::FiniteIteratorWithoutIterator,
                        span,
                    )),
            ));
        };

        let iterator = values.implementation_instance_data(*witness);
        let fulfillments = implementation_fulfillments(&binding_context, iterator.definition())?;

        let mut keys = Vec::new();

        for member in [protocol.iterator_next(), protocol.iterator_advance()] {
            // A built-in function ends by its own definition, and the default of `advance` only calls `next`.
            let key = match selected_callable(&binding_context, fulfillments.callables, member)? {
                Some(function) => self.declared_unit_key(function.into(), BoundUnitKind::CallableBody)?,
                None => None,
            };

            keys.extend(key.map(|key| (member, key)));
        }

        let promise = CursorPromise {
            header,
            evidence: &evidence,
            iterator: iterator.substitution(),
        };

        let Some(broken) = self.broken_cursor_promise(&keys, promise, cancellation)? else {
            return Ok(None);
        };

        let (returned, kind, label, related, note) = match broken {
            BrokenCursorPromise::Ends(returned, label) => (
                returned,
                DiagnosticKind::CheckingUnendingFiniteIterator,
                label,
                DiagnosticRelatedLocation::new(DiagnosticRelatedLocationKind::FiniteIteratorPromise, span),
                DiagnosticNoteKind::ShrinkCursorBeforeElement,
            ),
            BrokenCursorPromise::Counts(returned, remaining) => (
                returned,
                DiagnosticKind::CheckingInexactRemainingCount,
                DiagnosticLabelKind::InexactRemainingCount,
                DiagnosticRelatedLocation::new(DiagnosticRelatedLocationKind::RemainingCount, remaining),
                DiagnosticNoteKind::KeepRemainingExact,
            ),
        };

        Ok(Some(
            Diagnostic::new(kind, SeverityKind::Error)
                .with_primary_span(returned)
                .with_label(DiagnosticLabel::primary(label, returned))
                .with_related_location(related)
                .with_note(DiagnosticNote::new(note)),
        ))
    }

    /// Returns where the functions that move a cursor break what the implementation of `FiniteIterator` promises.
    fn broken_cursor_promise(
        &self,
        functions: &[(TraitCallableMemberSymbolId, BoundUnitKey)],
        promise: CursorPromise<'_>,
        cancellation: &CancellationToken,
    ) -> Result<Option<BrokenCursorPromise>, FactQueryError> {
        let constants = self.semantic_value_store()?;
        let next = self.iteration_protocol()?.iterator_next();
        let remaining = self.declared_remaining(promise.header, cancellation)?;

        let mut bodies = Vec::new();

        for (member, key) in functions {
            // A body with errors of its own reports them.
            let Some((unit, _)) = self.body_before_check(key, cancellation)?.ok() else {
                return Ok(None);
            };

            let steps = self.finite_steps_of_promise(&unit, promise, cancellation)?;

            // The key is shared.
            bodies.push((*member, CursorFunction { key: key.clone(), unit, steps }));
        }

        let measures = CursorMeasures::new(
            bodies.iter().map(|(_, function)| (&function.unit, &function.steps)),
            constants,
            &|ty| self.integer_representation(constants, ty),
        );

        let mut returns = Vec::new();
        let mut inexact = None;

        for (member, function) in bodies {
            let CursorFunction { key, unit, steps } = function;

            let used = ProofUse::Cursor {
                remaining: remaining.as_ref().map(RemainingFunction::callee),
                steps: &steps,
            };

            self.analyze_body(unit, &EndCalls::new(), &key, BodyScope::default(), cancellation, |analysis| {
                self.with_proofs_when(analysis, &key, used, cancellation, |proofs| {
                    returns.extend(
                        proofs
                            .obligations
                            .cursor_returns(&measures, remaining.as_ref())
                            .map_err(FactQueryError::SemanticValueStore)?,
                    );

                    // What `next` proves for every cursor also holds for one that `advance` moved.
                    if member == next
                        && let Some(remaining) = &remaining
                    {
                        inexact = proofs
                            .obligations
                            .inexact_remaining(remaining)
                            .map_err(FactQueryError::SemanticValueStore)?;
                    }

                    Ok(())
                })
            })?;
        }

        let span = |source: Option<SyntaxAnchor>| source_span(source.expect("the body of a function has source"));

        if let Some(endless) = endless_return(&returns) {
            let label = if endless.gives_elements {
                DiagnosticLabelKind::ElementWithoutProgress
            } else {
                DiagnosticLabelKind::EndMovedAway
            };

            return Ok(Some(BrokenCursorPromise::Ends(span(endless.source), label)));
        }

        let (Some(returned), Some(remaining)) = (inexact, &remaining) else {
            return Ok(None);
        };

        let declared = self
            .declared_unit_key(remaining.callable.definition().symbol(), BoundUnitKind::CallableBody)?
            .expect("an implementation of `remaining` in this package has a body");

        Ok(Some(BrokenCursorPromise::Counts(
            span(Some(returned)),
            source_span(declared.source()),
        )))
    }

    /// Returns the calls of a function that moves a cursor which take elements from another cursor whose type implements
    /// `FiniteIterator`.
    fn finite_steps_of_promise(
        &self,
        unit: &MirUnit,
        promise: CursorPromise<'_>,
        cancellation: &CancellationToken,
    ) -> Result<BTreeSet<MirOperationId>, FactQueryError> {
        let values = self.semantic_value_store()?;
        let context = self.binding_context(cancellation)?;
        let mut steps = BTreeSet::new();

        for (id, cursor) in self.cursor_steps(unit, cancellation)? {
            // The body speaks of the parameters of its own implementation, and the constraints of those of the promise.
            let cursor = values
                .substitute_type(cursor, promise.iterator)
                .map_err(FactQueryError::SemanticValueStore)?;

            if self.is_finite_cursor(&context, cursor, promise.evidence, cancellation)? {
                steps.insert(id);
            }
        }

        Ok(steps)
    }

    /// Returns the calls of a body that take elements from a cursor whose type implements `FiniteIterator`, as far as
    /// the constraints around the body show.
    pub(in crate::compilation::lowering) fn finite_steps(
        &self,
        unit: &MirUnit,
        analysis: &BodyAnalysis<'_>,
        cancellation: &CancellationToken,
    ) -> Result<BTreeSet<MirOperationId>, FactQueryError> {
        let calls = self.cursor_steps(unit, cancellation)?;
        let mut steps = BTreeSet::new();

        if calls.is_empty() {
            return Ok(steps);
        }

        let context = self.binding_context(cancellation)?;
        let declaration = analysis.context;
        let checker = self.checker_context_for(declaration.key(), cancellation)?;

        let mut evidence = bray_checker::active_constraint_evidence(&checker, declaration, &mut DiagnosticBag::new())?;

        evidence.extend(analysis.scope.guards());

        for (id, cursor) in calls {
            if self.is_finite_cursor(&context, cursor, &evidence, cancellation)? {
                steps.insert(id);
            }
        }

        Ok(steps)
    }

    /// Returns the calls of a body that take elements from a cursor, with the type of the cursor.
    fn cursor_steps(
        &self,
        unit: &MirUnit,
        cancellation: &CancellationToken,
    ) -> Result<Vec<(MirOperationId, TypeId)>, FactQueryError> {
        let values = self.semantic_value_store()?;
        let context = self.binding_context(cancellation)?;
        let protocol = self.iteration_protocol()?;
        let mut steps = Vec::new();

        for (id, operation) in unit.operations_with_ids() {
            let MirOperationKind::Call(call) = operation.kind() else {
                continue;
            };

            let MirCallTarget::Direct(callee) = call.target() else {
                continue;
            };

            let member = match callee.instance().definition().symbol() {
                AnySymbolId::TraitCallableMember(member) => Some(member),
                AnySymbolId::TraitCallableFulfillment(fulfillment) => fulfilled_callable(&context, fulfillment)?,
                _ => None,
            };

            if !member.is_some_and(|member| [protocol.iterator_next(), protocol.iterator_advance()].contains(&member)) {
                continue;
            }

            let Some(receiver) = call.arguments().first() else {
                continue;
            };

            let receiver = unit.operand_type(receiver.value()).expect("an argument belongs to its body");

            steps.push((id, values.unborrowed_type(receiver)));
        }

        Ok(steps)
    }

    /// Returns the `remaining` function that an implementation of `FiniteIterator` declares, for its own generic
    /// parameters.
    fn declared_remaining(
        &self,
        header: &ImplementationHeader,
        cancellation: &CancellationToken,
    ) -> Result<Option<RemainingFunction>, FactQueryError> {
        let values = self.semantic_value_store()?;

        let owner = GenericOwnerId::try_new(header.implementation().into_any())
            .expect("an implementation can have generic parameters");

        let substitution = identity_substitution(
            values,
            owner,
            &visible_generic_parameters(self.symbol_graph()?, header.implementation().into_any()),
        )?;

        let implementation = values
            .intern_implementation_instance(ImplementationInstanceData::new(header.implementation(), substitution))
            .map_err(FactQueryError::SemanticValueStore)?;

        self.remaining_function(implementation, cancellation)
    }
}
