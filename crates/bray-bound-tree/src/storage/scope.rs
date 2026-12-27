use std::collections::BTreeMap;

use bray_symbols::SymbolKind;

use crate::{
    AnyBoundNodeId, BoundBlockId, BoundExpression, BoundExpressionId, BoundPatternId, BoundUnit, BoundUnitView,
    BoundWalkEvent, StorageIdentity, StorageIdentityId, StoragePlan,
};

/// The owner of storage whose cleanup runs at one checked boundary.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum StorageScope {
    /// A lexical source block.
    Block(BoundBlockId),
    /// An iteration expression, including its source temporary and hidden cursor.
    Iteration(BoundExpressionId),
    /// The independent cancellation and disposal of a displaced with result.
    ScopedResultReplacement(BoundExpressionId),
    /// A whole unit that is one expression without a block, such as a default value.
    Unit(BoundExpressionId),
}

impl StorageScope {
    /// Returns the cursor scope introduced by a for, each, or Boolean fold.
    pub fn for_iteration(id: BoundExpressionId, expression: &BoundExpression) -> Option<Self> {
        match expression {
            BoundExpression::For(_) | BoundExpression::Generator(_) => Some(Self::Iteration(id)),
            BoundExpression::Structured(expression)
                if matches!(
                    expression.kind(),
                    crate::BoundStructuredExpressionKind::BooleanAllFold
                        | crate::BoundStructuredExpressionKind::BooleanAnyFold
                ) =>
            {
                Some(Self::Iteration(id))
            }
            _ => None,
        }
    }

    /// Returns the bound occurrence defining this cleanup boundary.
    pub const fn node(self) -> AnyBoundNodeId {
        match self {
            Self::Block(block) => AnyBoundNodeId::Block(block),
            Self::Iteration(expression) | Self::ScopedResultReplacement(expression) | Self::Unit(expression) => {
                AnyBoundNodeId::Expression(expression)
            }
        }
    }

    /// Returns the unit owning this scope.
    pub const fn unit(self) -> crate::BoundUnitId {
        self.node().unit()
    }
}

impl From<BoundBlockId> for StorageScope {
    fn from(block: BoundBlockId) -> Self {
        Self::Block(block)
    }
}

impl From<StorageScope> for AnyBoundNodeId {
    fn from(scope: StorageScope) -> Self {
        scope.node()
    }
}

/// Returns whether the selected exit determines its with expression's normal typed result.
pub fn scoped_exit_completes_result(
    view: BoundUnitView<'_>,
    expression: BoundExpressionId,
    exit: Option<crate::AnyBoundNodeId>,
) -> bool {
    let Some(crate::BoundExpression::Structured(scoped)) = view.expression(expression) else {
        panic!("selected scoped use retains its with expression");
    };

    let [body] = scoped.blocks() else {
        panic!("selected scoped use retains its body");
    };

    let syntax = view
        .block(*body)
        .expect("scoped body belongs to its unit")
        .origin()
        .source_anchor();

    match exit {
        Some(crate::AnyBoundNodeId::Block(block)) => block == *body,
        Some(crate::AnyBoundNodeId::Expression(transfer)) => {
            matches!(view.expression(transfer), Some(crate::BoundExpression::ControlTransfer(transfer)) if transfer.kind() == crate::BoundControlTransferKind::Yield && transfer.target() == Some(syntax))
        }
        _ => false,
    }
}

/// Returns whether one identity transfers through its checked unit boundary.
pub fn storage_identity_transfers_at_unit_exit(storage: &StoragePlan, identity: StorageIdentityId) -> bool {
    match storage.identity(identity) {
        Some(StorageIdentity::Result(_)) => true,
        Some(
            StorageIdentity::Receiver(_)
            | StorageIdentity::LocalOwned(_)
            | StorageIdentity::Static(_)
            | StorageIdentity::Parameter(_)
            | StorageIdentity::ContractParameter(_)
            | StorageIdentity::AnonymousParameter(_)
            | StorageIdentity::PredicateParameter(_)
            | StorageIdentity::PostconditionResult(_)
            | StorageIdentity::Entry(_)
            | StorageIdentity::Temporary(_)
            | StorageIdentity::Evaluated(_)
            | StorageIdentity::InvocationInput { .. }
            | StorageIdentity::CustomIndexBorrow(_)
            | StorageIdentity::InvocationResult(_)
            | StorageIdentity::ScopedCapability { .. }
            | StorageIdentity::ScopedResultReplacement(_)
            | StorageIdentity::Allocation(_)
            | StorageIdentity::CompilerCreated(_)
            | StorageIdentity::Alternative { .. }
            | StorageIdentity::Error(_),
        )
        | None => false,
    }
}

/// Returns whether the checked body owns the remaining represented parts of its destructor receiver.
pub fn storage_identity_is_destructor_receiver(
    unit: &BoundUnit,
    storage: &StoragePlan,
    identity: StorageIdentityId,
) -> bool {
    matches!(storage.identity(identity), Some(StorageIdentity::Receiver(_)))
        && unit.key().kind() == crate::BoundUnitKind::CallableBody
        && unit.key().declared_owner().kind() == SymbolKind::Destructor
}

/// Returns the owner type when an expression transfers the whole executing destructor receiver.
pub fn storage_expression_republishes_destructor_receiver(
    unit: &BoundUnit,
    storage: &StoragePlan,
    expression: BoundExpressionId,
) -> Option<bray_symbols::TypeId> {
    if unit.key().declared_owner().kind() != SymbolKind::Destructor {
        return None;
    }

    storage.node_plans((expression).into()).find_map(|plan| {
        if !matches!(
            plan.purpose(),
            crate::StorageAccessPurpose::Move | crate::StorageAccessPurpose::ValueTransfer
        ) || storage.resolved_projections(plan.access()) != Some(&[])
            || !storage_identity_is_destructor_receiver(unit, storage, storage.root_identity(plan.access())?)
        {
            return None;
        }

        storage.access(plan.access()).map(|access| access.reached_type())
    })
}

/// Lexical owner scopes derived from one complete bound unit.
pub struct StorageScopeOwners {
    nodes: BTreeMap<AnyBoundNodeId, StorageScope>,
    invocation_owners: BTreeMap<crate::BoundExecutionSite, StorageScope>,
    root: Option<StorageScope>,
    unit: crate::BoundUnitKind,
}

impl StorageScopeOwners {
    /// Derives lexical storage owners from the unit's bound-tree structure.
    pub fn collect(unit: &BoundUnit) -> Self {
        let mut nodes = BTreeMap::new();

        let mut root = match unit.root() {
            crate::BoundUnitRoot::Expression(expression) => Some(StorageScope::Unit(expression)),
            _ => None,
        };

        let mut scopes = Vec::from_iter(root);

        for event in unit.view().walk(unit.root()) {
            match event {
                BoundWalkEvent::Enter(AnyBoundNodeId::Block(block)) => {
                    root.get_or_insert(StorageScope::Block(block));
                    scopes.push(StorageScope::Block(block));
                    nodes.insert(block.into(), StorageScope::Block(block));
                }
                BoundWalkEvent::Enter(node) => {
                    if let Some(scope) = scopes.last().copied() {
                        nodes.insert(node, scope);
                    }

                    scopes.extend(iteration_scope(unit, node));
                }
                BoundWalkEvent::Exit(AnyBoundNodeId::Block(_)) => {
                    scopes.pop();
                }
                BoundWalkEvent::Exit(node) => {
                    if iteration_scope(unit, node).is_some() {
                        scopes.pop();
                    }
                }
            }
        }

        let mut invocation_owners = BTreeMap::new();

        for (id, expression) in unit.tree().expressions() {
            if let Some(scope) = StorageScope::for_iteration(id, expression) {
                invocation_owners.insert(crate::BoundExecutionSite::Iterate(id), scope);
                invocation_owners.insert(crate::BoundExecutionSite::Next(id), scope);
            }

            match expression {
                BoundExpression::Match(expression) => {
                    for arm in expression.arms() {
                        assign_pattern_scope(unit.view(), arm.pattern(), arm.body(), &mut nodes);
                    }
                }
                BoundExpression::For(expression) => {
                    invocation_owners.insert(crate::BoundExecutionSite::Next(id), expression.body().into());

                    assign_pattern_scope(unit.view(), expression.pattern(), expression.body(), &mut nodes);
                }
                BoundExpression::Generator(expression) => {
                    invocation_owners.insert(crate::BoundExecutionSite::Next(id), expression.body().into());

                    assign_pattern_scope(unit.view(), expression.pattern(), expression.body(), &mut nodes);
                }
                BoundExpression::Structured(expression) => {
                    if expression.kind() == crate::BoundStructuredExpressionKind::With {
                        let [scope] = expression.blocks() else {
                            panic!("with occurrence {id:?} retains its sole body scope");
                        };

                        invocation_owners.insert(crate::BoundExecutionSite::ScopedEnter(id), (*scope).into());

                        for pattern in expression.patterns() {
                            assign_pattern_scope(unit.view(), *pattern, *scope, &mut nodes);
                        }
                    }

                    if matches!(
                        expression.kind(),
                        crate::BoundStructuredExpressionKind::PatternTest
                            | crate::BoundStructuredExpressionKind::Condition
                    ) && let ([subject], [scope]) = (expression.operands(), expression.blocks())
                    {
                        assign_expression_scope(unit.view(), *subject, *scope, &mut nodes);
                    }

                    if expression.kind() == crate::BoundStructuredExpressionKind::Condition
                        && let ([condition], [scope]) = (expression.operands(), expression.blocks())
                    {
                        assign_condition_bindings(unit.view(), *condition, *scope, &mut nodes);
                    }
                }
                BoundExpression::Block(_)
                | BoundExpression::Literal(_)
                | BoundExpression::Name(_)
                | BoundExpression::PatternReference(_)
                | BoundExpression::UnresolvedReference(_)
                | BoundExpression::Unary(_)
                | BoundExpression::Binary(_)
                | BoundExpression::Assignment(_)
                | BoundExpression::Call(_)
                | BoundExpression::BoxConstruction(_)
                | BoundExpression::ErrorCall(_)
                | BoundExpression::Conversion(_)
                | BoundExpression::ErrorConversion(_)
                | BoundExpression::AnonymousCallable(_)
                | BoundExpression::Await(_)
                | BoundExpression::StructConstruction(_)
                | BoundExpression::MemberAccess(_)
                | BoundExpression::LeadingDotVariant(_)
                | BoundExpression::UnqualifiedVariant(_)
                | BoundExpression::TraitQualifiedMember(_)
                | BoundExpression::ControlTransfer(_)
                | BoundExpression::Error(_) => {}
            }
        }

        Self {
            nodes,
            invocation_owners,
            root,
            unit: unit.key().kind(),
        }
    }

    /// Returns the lexical owner for one storage identity.
    pub fn scope(&self, identity: Option<StorageIdentity>) -> Option<StorageScope> {
        match identity {
            Some(StorageIdentity::Static(_)) | None => None,
            Some(StorageIdentity::ScopedCapability { expression, .. }) => self
                .invocation_owners
                .get(&crate::BoundExecutionSite::ScopedEnter(expression))
                .copied(),
            Some(StorageIdentity::ScopedResultReplacement(expression)) => {
                Some(StorageScope::ScopedResultReplacement(expression))
            }
            Some(StorageIdentity::InvocationResult(occurrence)) => self
                .invocation_owners
                .get(&occurrence)
                .copied()
                .or_else(|| self.nodes.get(&occurrence.node()).copied())
                .or(self.root),
            Some(identity) if identity.borrows_input_storage(self.unit) => None,
            Some(identity) => identity
                .definition_node()
                .and_then(|node| self.nodes.get(&node).copied())
                .or(self.root),
        }
    }

    /// Returns the lexical owner for one identity in a storage plan.
    pub fn identity_scope(&self, storage: &StoragePlan, identity: StorageIdentityId) -> Option<StorageScope> {
        self.scope(storage.identity(identity))
    }
}

fn assign_expression_scope(
    view: BoundUnitView<'_>,
    expression: BoundExpressionId,
    scope: BoundBlockId,
    nodes: &mut BTreeMap<AnyBoundNodeId, StorageScope>,
) {
    let original = nodes.get(&expression.into()).copied();
    let mut pending = vec![expression];

    while let Some(expression) = pending.pop() {
        if nodes.get(&expression.into()).copied() != original {
            continue;
        }

        nodes.insert(expression.into(), scope.into());

        if let Some(expression) = view.expression(expression) {
            pending.extend(expression.child_expressions());
        }
    }
}

fn assign_condition_bindings(
    view: BoundUnitView<'_>,
    condition: BoundExpressionId,
    scope: BoundBlockId,
    nodes: &mut BTreeMap<AnyBoundNodeId, StorageScope>,
) {
    let mut pending = vec![condition];

    while let Some(condition) = pending.pop() {
        match view.expression(condition) {
            Some(BoundExpression::Binary(binary)) if binary.operator() == crate::BoundOperator::LogicalAnd => {
                pending.extend(binary.operands());
            }
            Some(BoundExpression::Structured(binding))
                if binding.kind() == crate::BoundStructuredExpressionKind::PatternBinding =>
            {
                for pattern in binding.patterns() {
                    assign_pattern_scope(view, *pattern, scope, nodes);
                }
            }
            _ => {}
        }
    }
}

fn assign_pattern_scope(
    view: BoundUnitView<'_>,
    pattern: BoundPatternId,
    scope: BoundBlockId,
    nodes: &mut BTreeMap<AnyBoundNodeId, StorageScope>,
) {
    nodes.extend(view.nodes(pattern).map(|node| (node, scope.into())));
}

/// Returns the scope that an iteration opens for its own values.
fn iteration_scope(unit: &BoundUnit, node: AnyBoundNodeId) -> Option<StorageScope> {
    let AnyBoundNodeId::Expression(id) = node else {
        return None;
    };

    StorageScope::for_iteration(id, unit.tree().expression(id)?)
}
