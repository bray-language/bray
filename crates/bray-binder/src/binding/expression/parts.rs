use bray_bound_tree::{
    BoundArgument, BoundCallExpression, BoundExpression, BoundExpressionId, BoundGenericArgument, BoundReferenceTarget,
    BoundStructuredExpression, BoundStructuredExpressionKind, BoundUnitKind, IterationSourceMode,
};
use bray_compiler_known::CompilerKnownDeclarationKey;
use bray_diagnostics::{
    Diagnostic, DiagnosticKind, DiagnosticLabel, DiagnosticLabelKind, DiagnosticNote, DiagnosticNoteKind, SeverityKind,
};
use bray_symbols::{
    AnySymbolId, BorrowKind, FunctionSymbolId, GenericTypeParameterSymbolId, LocalScopeId, SelfTypeContext, TypeId,
};
use bray_syntax::{
    GeneratorIterationExpressionSyntax, IterationSourceSyntax, SourceSyntaxNode, StructConstructionBodySyntax,
};

use super::super::BindingResult;
use super::ExpressionBinder;
use super::support::iteration_source_mode;
use crate::binder::Binder;
use crate::lookup::NameAccess;
use crate::{BindingQueryContext, WholeAndPart};

/// The source of an iteration, and how the iteration takes it.
pub(super) struct BoundSource {
    pub(super) expression: BoundExpressionId,
    pub(super) mode: IterationSourceMode,
    /// Whether the iteration goes over the parts of a value.
    pub(super) has_parts: bool,
}

impl ExpressionBinder {
    /// Binds the source of an iteration. Only a `for` loop and a construction can go over the parts of a value.
    pub(super) fn bind_iteration_source<C>(
        &mut self,
        binder: &mut Binder<'_, C>,
        scope: LocalScopeId,
        syntax: &IterationSourceSyntax,
        allows_parts: bool,
    ) -> BindingResult<BoundSource, C::UpstreamError>
    where
        C: BindingQueryContext + ?Sized,
    {
        let expression = self.bind_expression(binder, scope, Some(&syntax.expression()))?;

        if syntax.parts_token().is_none() {
            return Ok(BoundSource {
                expression,
                mode: iteration_source_mode(binder.unit_view(), syntax, expression),
                has_parts: false,
            });
        }

        let part = if allows_parts && names_receiver(binder, expression) {
            whole_and_part(binder)?.map(|types| types.part)
        } else {
            None
        };

        let problem = match part {
            None => Some((
                DiagnosticKind::BindingMisplacedParts,
                DiagnosticNoteKind::UsePartsInMarkedImplementation,
            )),
            // Every part of every loop has the same type in the body, so two parts at once would look alike.
            Some(_) if self.is_in_parts_loop => {
                Some((DiagnosticKind::BindingNestedParts, DiagnosticNoteKind::SeparatePartsLoops))
            }
            Some(_) => None,
        };

        let expression = match (part, problem) {
            (Some(part), None) => self.push_parts_cursor(binder, syntax, expression, part)?,
            (_, problem) => {
                if let Some((kind, note)) = problem {
                    let span = syntax.source().span(syntax.range());

                    binder.add_diagnostic(
                        Diagnostic::new(kind, SeverityKind::Error)
                            .with_primary_span(span)
                            .with_label(DiagnosticLabel::primary(DiagnosticLabelKind::PartsSource, span))
                            .with_note(DiagnosticNote::new(note)),
                    );
                }

                self.push_error(binder, Some(syntax))?
            }
        };

        Ok(BoundSource {
            expression,
            mode: IterationSourceMode::Move,
            has_parts: true,
        })
    }

    /// Binds the construction of a value from one value for each of its parts.
    pub(super) fn bind_parts_construction<C>(
        &mut self,
        binder: &mut Binder<'_, C>,
        scope: LocalScopeId,
        syntax: &StructConstructionBodySyntax,
        iteration: &GeneratorIterationExpressionSyntax,
        head: Option<BoundExpressionId>,
    ) -> BindingResult<BoundExpressionId, C::UpstreamError>
    where
        C: BindingQueryContext + ?Sized,
    {
        let goes_over_parts = iteration.iteration_source().parts_token().is_some();

        let types = whole_and_part(binder)?;

        // A source with `parts` in the wrong place has an error of its own.
        let problem = match types {
            _ if !goes_over_parts => true,
            Some(types) => !head.is_some_and(|head| names_whole(binder, head, types.parameter)),
            None => false,
        };

        if problem {
            let span = syntax.source().span(syntax.range());

            binder.add_diagnostic(
                Diagnostic::new(DiagnosticKind::BindingConstructionWithoutParts, SeverityKind::Error)
                    .with_primary_span(span)
                    .with_label(DiagnosticLabel::primary(DiagnosticLabelKind::PartsConstruction, span))
                    .with_note(DiagnosticNote::new(DiagnosticNoteKind::ConstructFromParts)),
            );

            return self.push_error(binder, Some(syntax));
        }

        self.bind_generator_region(
            binder,
            scope,
            syntax,
            iteration,
            BoundStructuredExpressionKind::PartsConstruction,
            types.map(|types| types.whole),
        )
    }

    /// Binds `parts self` to the call that makes the cursor over the parts of the value that `self` names.
    fn push_parts_cursor<C>(
        &mut self,
        binder: &mut Binder<'_, C>,
        syntax: &IterationSourceSyntax,
        receiver: BoundExpressionId,
        part: TypeId,
    ) -> BindingResult<BoundExpressionId, C::UpstreamError>
    where
        C: BindingQueryContext + ?Sized,
    {
        let origin = binder.source_origin(syntax);

        let borrow = BoundStructuredExpression::new(
            origin,
            BoundStructuredExpressionKind::Borrow,
            [receiver],
            [],
            [],
            None,
            false,
        );

        let borrow = self.push(binder, BoundExpression::Structured(borrow.with_borrow_kind(BorrowKind::Shared)))?;

        let key = CompilerKnownDeclarationKey::try_new("PartsOf").expect("the key of the declaration is valid");

        let function: FunctionSymbolId = binder
            .binding_context()
            .symbols()
            .compiler_known_provider()
            .declaration_symbol(&key)
            .expect("the catalog declares how to go over the parts of a value");

        let callee = BoundReferenceTarget::Surface(function.into());
        let callee = self.push_resolved_reference(binder, origin, false, callee, NameAccess::Internal)?;

        self.push(
            binder,
            BoundExpression::Call(BoundCallExpression::pending(
                origin,
                callee,
                [BoundGenericArgument::Type(part)],
                [BoundArgument::new(borrow, None, false)],
            )),
        )
    }
}

/// Whether an expression names the type that the implementation is for.
fn names_whole<C>(binder: &Binder<'_, C>, expression: BoundExpressionId, whole: GenericTypeParameterSymbolId) -> bool
where
    C: BindingQueryContext + ?Sized,
{
    matches!(
        binder.unit_view().expression(expression),
        Some(BoundExpression::Name(name))
            if matches!(name.target(), BoundReferenceTarget::SelfType(_))
                || name.target() == BoundReferenceTarget::Surface(whole.into())
    )
}

/// Whether an expression is `self` and nothing else.
fn names_receiver<C>(binder: &Binder<'_, C>, expression: BoundExpressionId) -> bool
where
    C: BindingQueryContext + ?Sized,
{
    matches!(
        binder.unit_view().expression(expression),
        Some(BoundExpression::Name(name))
            if matches!(name.target(), BoundReferenceTarget::Surface(AnySymbolId::ReceiverParameter(_)))
    )
}

/// Returns the types of the whole value and of a part when the body belongs to an implementation with `@parts`. A lambda
/// has a body of its own.
fn whole_and_part<C>(binder: &Binder<'_, C>) -> BindingResult<Option<WholeAndPart>, C::UpstreamError>
where
    C: BindingQueryContext + ?Sized,
{
    let key = binder.unit_view().key();

    if key.kind() != BoundUnitKind::CallableBody {
        return Ok(None);
    }

    let context = binder.binding_context();
    let symbols = context.symbols();

    let owner = symbols
        .symbol_for_key(key.declared_owner())
        .expect("a bound unit belongs to a declaration");

    let Some(context_of_self) = SelfTypeContext::try_new(owner).or_else(|| symbols.enclosing_self_type_context(owner))
    else {
        return Ok(None);
    };

    Ok(context.whole_and_part(context_of_self)?)
}
