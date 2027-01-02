use std::collections::BTreeMap;
use std::sync::Arc;

use bray_bound_tree::{
    AnyBoundNodeId, BoundBlockId, BoundCallableBodyId, BoundExpression, BoundExpressionId, BoundUnit, BoundUnitRoot,
    BoundUnitView, BoundUnresolvedReferenceKind, BoundWalkEvent,
};
use bray_symbols::{
    AvailableCompilerKnownSymbols, CallableSymbolId, SemanticValueStore, SymbolGraph, SymbolQueryContract,
    SymbolQueryRequest, TypeId,
};
use bray_target::TargetProfile;

use crate::{
    CheckerQueryResult, CheckerRequestContext, CheckerSemanticQueryProvider, CheckerSource,
    ImplementationHookResolution, KnownTypes, SemanticUnitContext,
};

/// A read-only view of one bound unit for focused checker services.
pub struct CheckerUnitView<'view, C>
where
    C: CheckerRequestContext + ?Sized,
{
    unit: &'view BoundUnit,
    semantic_context: &'view SemanticUnitContext,
    context: &'view C,
    source_snapshot: Option<&'view bray_source::SourceSnapshot>,
    part: Option<BoundExpressionId>,
    known_types: Option<&'view KnownTypes>,
}

impl<C> Clone for CheckerUnitView<'_, C>
where
    C: CheckerRequestContext + ?Sized,
{
    fn clone(&self) -> Self {
        *self
    }
}

impl<C> Copy for CheckerUnitView<'_, C> where C: CheckerRequestContext + ?Sized {}

/// The exact root category exposed by a checker unit view.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum CheckerUnitRoot {
    /// A declared or anonymous callable body.
    CallableBody(BoundCallableBodyId),
    /// A declaration-owned expression.
    Expression(BoundExpressionId),
    /// An ordered declaration-owned expression sequence.
    ExpressionSequence(BoundBlockId),
}

impl CheckerUnitRoot {
    const fn from_bound_root(root: BoundUnitRoot) -> Self {
        match root {
            BoundUnitRoot::CallableBody { body, .. } | BoundUnitRoot::AnonymousCallable { body, .. } => {
                Self::CallableBody(body)
            }
            BoundUnitRoot::Expression(expression) => Self::Expression(expression),
            BoundUnitRoot::ExpressionSequence(block) => Self::ExpressionSequence(block),
        }
    }
}

impl<'view, C> CheckerUnitView<'view, C>
where
    C: CheckerRequestContext + ?Sized,
{
    /// Creates a read-only checker view over one canonical bound unit.
    ///
    /// The semantic context must describe the supplied bound unit.
    pub fn new(unit: &'view BoundUnit, semantic_context: &'view SemanticUnitContext, context: &'view C) -> Self {
        assert_eq!(
            semantic_context.kind(),
            unit.key().kind(),
            "checker context category must match the requested bound unit"
        );

        assert_eq!(
            semantic_context.key(),
            unit.key(),
            "checker context must describe the requested bound unit"
        );

        Self {
            unit,
            semantic_context,
            context,
            source_snapshot: None,
            part: None,
            known_types: None,
        }
    }

    /// Adds the types that the variables and the receivers of the unit have so far.
    pub fn with_known_types(mut self, types: &'view KnownTypes) -> Self {
        self.known_types = Some(types);

        self
    }

    pub(crate) const fn known_types(self) -> Option<&'view KnownTypes> {
        self.known_types
    }

    /// Whether an expression is a name that no value has, so that it can only be a variant of the expected union.
    /// Inside `case First { … }`, `First` is one once the type of the matched value makes the pattern a variant.
    pub fn names_unqualified_variant(self, expression: BoundExpressionId) -> bool {
        match self.view().expression(expression) {
            Some(BoundExpression::UnqualifiedVariant(_)) => true,
            Some(BoundExpression::PatternReference(reference)) => {
                matches!(
                    reference.unresolved_kind(),
                    BoundUnresolvedReferenceKind::NotFound | BoundUnresolvedReferenceKind::WrongKind
                ) && !self.view().is_callee(expression)
                    && self
                        .known_types
                        .and_then(|types| types.pattern(reference.pattern()))
                        .is_some_and(|pattern| pattern.target().is_some() && !pattern.is_recovered())
            }
            _ => false,
        }
    }

    /// Limits this view to one expression of the unit, such as the initializer of a variable. The rest of the unit then
    /// has no types.
    pub fn with_part(mut self, expression: BoundExpressionId) -> Self {
        self.part = Some(expression);

        self
    }

    /// Returns the one expression that this view is limited to, when any.
    pub(crate) const fn part(self) -> Option<BoundExpressionId> {
        self.part
    }

    /// Returns the node that contains everything in this view.
    pub(crate) fn outermost_node(self) -> AnyBoundNodeId {
        match self.part {
            Some(expression) => expression.into(),
            None => match self.root() {
                CheckerUnitRoot::CallableBody(body) => body.into(),
                CheckerUnitRoot::Expression(expression) => expression.into(),
                CheckerUnitRoot::ExpressionSequence(block) => block.into(),
            },
        }
    }

    /// Returns the type of a receiver whose check is finished. The rest of the unit needs only its type, so this view
    /// leaves out what is below it.
    pub fn finished_receiver(self, expression: BoundExpressionId) -> Option<TypeId> {
        self.known_types?.finished_receiver(expression)
    }

    /// Returns the type of an item of a block whose check is finished. This view leaves the whole item out.
    pub(crate) fn finished_item(self, expression: BoundExpressionId) -> Option<TypeId> {
        self.known_types?.finished_item(expression)
    }

    /// Returns the nodes in this view, each before its children, in source order.
    pub fn nodes(self) -> impl Iterator<Item = AnyBoundNodeId> + use<'view, C> {
        let mut nodes = self.view().nodes(self.outermost_node());

        std::iter::from_fn(move || {
            let mut node = nodes.next()?;

            while self.leaves_out(node) {
                nodes.skip_children();
                node = nodes.next()?;
            }

            if self.leaves_out_children(node) {
                nodes.skip_children();
            }

            Some(node)
        })
    }

    /// Returns the expressions in this view, each before those inside it, in source order.
    pub fn expressions(self) -> impl Iterator<Item = (BoundExpressionId, &'view BoundExpression)> + use<'view, C> {
        self.nodes().filter_map(move |node| match node {
            AnyBoundNodeId::Expression(id) => {
                Some((id, self.view().expression(id).expect("a visited expression is committed")))
            }
            AnyBoundNodeId::Pattern(_) | AnyBoundNodeId::Block(_) | AnyBoundNodeId::CallableBody(_) => None,
        })
    }

    /// Walks through the nodes in this view.
    pub(crate) fn walk(self) -> impl Iterator<Item = BoundWalkEvent> + use<'view, C> {
        let mut walk = self.view().walk(self.outermost_node());

        std::iter::from_fn(move || {
            loop {
                let event = walk.next()?;

                let BoundWalkEvent::Enter(node) = event else {
                    return Some(event);
                };

                if self.leaves_out(node) {
                    walk.skip_children();
                    walk.next().expect("a walk leaves every node that it enters");

                    continue;
                }

                if self.leaves_out_children(node) {
                    walk.skip_children();
                }

                return Some(event);
            }
        })
    }

    fn leaves_out(self, node: AnyBoundNodeId) -> bool {
        matches!(node, AnyBoundNodeId::Expression(expression) if self.finished_item(expression).is_some())
    }

    fn leaves_out_children(self, node: AnyBoundNodeId) -> bool {
        matches!(node, AnyBoundNodeId::Expression(expression) if self.finished_receiver(expression).is_some())
    }

    /// Supplies the exact preparsed source snapshot owned by this unit's declaration fragment.
    pub fn with_source_snapshot(mut self, source: &'view bray_source::SourceSnapshot) -> Self {
        assert_eq!(
            source.source_id(),
            self.unit.key().source().source_id(),
            "unit source identity must match its snapshot"
        );

        self.source_snapshot = Some(source);

        self
    }

    /// Returns the read-only bound unit view to analyze.
    pub fn view(self) -> BoundUnitView<'view> {
        self.unit.view()
    }

    /// Returns the canonical bound unit being analyzed.
    pub const fn unit(self) -> &'view BoundUnit {
        self.unit
    }

    /// Returns the exact bound root to analyze.
    pub const fn root(self) -> CheckerUnitRoot {
        CheckerUnitRoot::from_bound_root(self.unit.root())
    }

    /// Returns whether `expression` is an assertion that forms a whole entry of
    /// `requires(...)` or `ensures(...)`. Such an entry contributes only its condition here.
    /// Its check runs where the contract applies.
    pub(crate) fn is_contract_assertion(self, expression: bray_bound_tree::BoundExpressionId) -> bool {
        matches!(self.view().expression(expression), Some(bray_bound_tree::BoundExpression::Structured(structured))
                if structured.kind() == bray_bound_tree::BoundStructuredExpressionKind::Assertion)
            && matches!(
                self.unit.key().source().syntax_kind(),
                bray_syntax::SyntaxKind::RequiresClause | bray_syntax::SyntaxKind::EnsuresClause
            )
            && matches!(self.root(), CheckerUnitRoot::ExpressionSequence(block)
            if self.view().block(block).is_some_and(|block| {
                block.items().iter().any(|item| item.expression() == Some(expression))
            }))
    }

    /// Returns the category-specific semantic inputs active at unit entry.
    pub const fn semantic_context(self) -> &'view SemanticUnitContext {
        self.semantic_context
    }

    pub const fn context(self) -> &'view C {
        self.context
    }

    /// Returns the callable declaration that semantically contains this unit, when any.
    pub(crate) fn containing_callable(self) -> Option<CallableSymbolId> {
        let mut symbol = match self.semantic_context {
            SemanticUnitContext::CallableBody(context)
            | SemanticUnitContext::RuntimeDefault(context)
            | SemanticUnitContext::ConstantTemplate(context)
            | SemanticUnitContext::EmbeddedConstant(context)
            | SemanticUnitContext::PredicateDefinition(context)
            | SemanticUnitContext::Constraint(context)
            | SemanticUnitContext::TargetGate(context) => context.declaration(),
            SemanticUnitContext::ContractClause(context) => context.declaration().declaration(),
            SemanticUnitContext::AnonymousCallable(_) => return None,
        };

        loop {
            if let Some(callable) = CallableSymbolId::try_from_any(symbol) {
                return Some(callable);
            }

            symbol = self.symbols().containing_symbol(symbol)?;
        }
    }

    /// Returns the canonical semantic values referenced by the bound unit.
    pub fn semantic_values(self) -> &'view SemanticValueStore {
        self.context.semantic_values()
    }

    /// Returns the compilation-wide symbol graph.
    pub fn symbols(self) -> &'view SymbolGraph {
        self.context.symbols()
    }

    pub(crate) fn lookup_member(
        self,
        owner: bray_symbols::AnySymbolId,
        name: &str,
    ) -> CheckerQueryResult<bray_symbols::MemberLookupResult<bray_symbols::AnySymbolId>, C::UpstreamError> {
        self.context.lookup_member(owner, name)
    }

    pub(crate) fn member_name(
        self,
        member: bray_symbols::AnySymbolId,
    ) -> CheckerQueryResult<Option<&'view bray_symbols::SymbolName>, C::UpstreamError> {
        self.context.member_name(member)
    }

    pub(crate) fn structure(
        self,
        id: bray_symbols::StructSymbolId,
    ) -> CheckerQueryResult<Option<&'view bray_symbols::StructSymbol>, C::UpstreamError> {
        self.context.structure(id)
    }

    pub(crate) fn union(
        self,
        id: bray_symbols::UnionSymbolId,
    ) -> CheckerQueryResult<Option<&'view bray_symbols::UnionSymbol>, C::UpstreamError> {
        self.context.union(id)
    }

    pub(crate) fn union_variant(
        self,
        id: bray_symbols::UnionVariantSymbolId,
    ) -> CheckerQueryResult<Option<&'view bray_symbols::UnionVariantSymbol>, C::UpstreamError> {
        self.context.union_variant(id)
    }

    pub(crate) fn union_payload_field(
        self,
        id: bray_symbols::UnionPayloadFieldSymbolId,
    ) -> CheckerQueryResult<Option<&'view bray_symbols::UnionPayloadFieldSymbol>, C::UpstreamError> {
        self.context.union_payload_field(id)
    }

    pub(crate) fn member_allows_mutation(
        self,
        member: bray_symbols::AnySymbolId,
    ) -> CheckerQueryResult<bool, C::UpstreamError> {
        Ok(match member {
            bray_symbols::AnySymbolId::StructField(field) => self
                .context
                .struct_field(field)?
                .is_some_and(bray_symbols::StructFieldSymbol::allows_mutation),
            bray_symbols::AnySymbolId::UnionPayloadField(field) => self
                .context
                .union_payload_field(field)?
                .is_some_and(bray_symbols::UnionPayloadFieldSymbol::allows_mutation),
            _ => false,
        })
    }

    /// Returns target-available compiler-known identities and behavior roles.
    pub fn available_compiler_known_symbols(self) -> &'view AvailableCompilerKnownSymbols {
        self.context.available_compiler_known_symbols()
    }

    /// Resolves compiler behavior carried by one exact declaration identity.
    pub(crate) fn implementation_hook(
        self,
        symbol: bray_symbols::AnySymbolId,
    ) -> CheckerQueryResult<Option<ImplementationHookResolution>, C::UpstreamError> {
        self.context.implementation_hook(symbol)
    }

    /// Returns the selected language-level target profile.
    pub fn selected_target(self) -> &'view TargetProfile {
        self.context.selected_target()
    }

    /// Checks one source constant expression embedded in a type template.
    pub(crate) fn checked_constant_expression(
        self,
        occurrence: &bray_symbols::ConstantExpressionOccurrence,
    ) -> CheckerQueryResult<bray_diagnostics::DiagnosticResult<bray_symbols::ConstantTermId>, C::UpstreamError> {
        self.context.checked_constant_expression(occurrence)
    }

    pub(crate) fn implementation_selection_with_constraint_evidence(
        self,
        requirement: bray_symbols::ImplementationRequirementKey,
        evidence: &[bray_symbols::CheckedConstraintKind],
    ) -> CheckerQueryResult<bray_diagnostics::DiagnosticResult<bray_symbols::ImplementationSelection>, C::UpstreamError>
    {
        self.context
            .implementation_selection_with_constraint_evidence(requirement, evidence)
    }

    /// Returns the checked representation contract for one declared type.
    pub(crate) fn declared_type_representation(
        self,
        subject: bray_symbols::NamedTypeSymbolId,
    ) -> CheckerQueryResult<
        bray_diagnostics::DiagnosticResult<bray_symbols::DeclaredTypeRepresentation>,
        C::UpstreamError,
    > {
        self.context.declared_type_representation(subject)
    }

    pub(crate) fn declared_type_lifecycle(
        self,
        subject: bray_symbols::NamedTypeSymbolId,
    ) -> CheckerQueryResult<bray_diagnostics::DiagnosticResult<bray_symbols::TypeLifecycle>, C::UpstreamError> {
        self.context.declared_type_lifecycle(subject)
    }

    /// Resolves a bound source anchor without exposing its source snapshot.
    pub fn source(self, anchor: bray_declarations::SyntaxAnchor) -> CheckerSource<'view> {
        if let Some(source) = self.source_snapshot {
            assert_eq!(
                source.source_id(),
                anchor.source_id(),
                "fragment expression source must match its unit"
            );

            return CheckerSource::new(source, anchor.text_range(source));
        }

        self.context.source(anchor)
    }

    /// Requests one exact symbol-owned semantic query.
    pub fn resolve_symbol_query<F>(
        self,
        request: SymbolQueryRequest<F>,
    ) -> CheckerQueryResult<
        Arc<bray_diagnostics::DiagnosticResult<<F as bray_symbols::SymbolQueryContract>::Value>>,
        C::UpstreamError,
    >
    where
        F: SymbolQueryContract,
        C: CheckerSemanticQueryProvider<F>,
    {
        self.context.resolve_symbol_query(request)
    }

    /// Returns whether compilation cancellation has been requested.
    pub fn is_cancelled(self) -> bool {
        self.context.cancellation().is_cancelled()
    }
}

pub(crate) fn assert_unit_inputs<C, const N: usize>(
    request: CheckerUnitView<'_, C>,
    inputs: [(&str, (bray_bound_tree::BoundUnitId, bray_bound_tree::BoundUnitKind)); N],
) where
    C: CheckerRequestContext + ?Sized,
{
    let expected = (request.unit().unit(), request.unit().key().kind());

    for (input, actual) in inputs {
        assert_eq!(actual, expected, "checker input {input} must describe the requested bound unit");
    }
}

pub(crate) fn expression_block_owners<C>(
    request: CheckerUnitView<'_, C>,
    expressions: impl IntoIterator<Item = BoundExpressionId>,
) -> BTreeMap<BoundBlockId, BoundExpressionId>
where
    C: CheckerRequestContext + ?Sized,
{
    let mut owners = BTreeMap::new();

    for expression in expressions {
        if request.is_cancelled() {
            return owners;
        }

        let Some(bound) = request.view().expression(expression) else {
            panic!("expression {:?} must have a committed node and inference input", expression);
        };

        for block in bound.child_blocks() {
            owners.insert(block, expression);
        }
    }

    owners
}

#[cfg(test)]
mod tests {
    use bray_bound_tree::BoundUnitId;

    use super::{CheckerUnitRoot, CheckerUnitView, assert_unit_inputs};
    use crate::test_support::{TestCheckerContext, callable_entry, expression_unit};

    #[test]
    fn views_are_send_and_sync() {
        fn assert_send_sync<T: Send + Sync>() {}

        assert_send_sync::<CheckerUnitView<'static, TestCheckerContext>>();
        assert_send_sync::<CheckerUnitRoot>();
    }

    #[test]
    #[should_panic(expected = "checker input expression types must describe")]
    fn semantic_input_mismatch_exposes_both_unit_identities() {
        let (unit, _) = expression_unit(BoundUnitId::new(7), |_, _| Vec::new());

        let entry = callable_entry(unit.key());
        let context = TestCheckerContext::new(false);

        let request = CheckerUnitView::new(&unit, &entry, &context);

        let actual_unit = BoundUnitId::new(11);
        let actual_kind = unit.key().kind();

        assert_unit_inputs(request, [("expression types", (actual_unit, actual_kind))]);
    }
}
