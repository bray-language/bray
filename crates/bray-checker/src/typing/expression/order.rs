use std::collections::{BTreeMap, BTreeSet};

use bray_bound_tree::{
    AnyBoundNodeId, BoundBlockItem, BoundControlTransferKind, BoundExpression, BoundExpressionId, BoundPatternId,
    BoundStructuredExpressionKind, BoundUnitView, CheckedPatterns, PatternBindingTypeEntry, PatternCheckEntry,
};
use bray_declarations::SyntaxAnchor;
use bray_symbols::{LocalBindingSymbolId, TypeId};
use hashbrown::{HashMap, HashSet};

use super::check::ExpressionCheckInput;
use super::pattern_reference::pattern_binding_reference;
use crate::typing::pattern::pattern_sources;
use crate::{CheckerRequestContext, CheckerUnitRoot, CheckerUnitView, PatternSource};

/// An expression that gets its own check: one that gives variables their types, such as the initializer of a `let`, a
/// receiver, such as `a.b()` in `a.b().c()`, or a statement.
pub struct TypeSource {
    expression: BoundExpressionId,
    patterns: Vec<PatternSource>,
    role: Option<SourceRole>,
    /// Whether the check of something inside isn't finished.
    has_unfinished_part: bool,
}

/// Why nothing else in the unit changes what a source means.
#[derive(Clone, Copy, Eq, PartialEq)]
enum SourceRole {
    /// It is a receiver. The expression around it needs its type.
    Receiver,
    /// It is an item of a block.
    Item,
}

impl TypeSource {
    /// Returns the expression.
    pub const fn expression(&self) -> BoundExpressionId {
        self.expression
    }

    /// Returns the patterns that hold the variables.
    pub fn patterns(&self) -> &[PatternSource] {
        &self.patterns
    }

    /// Returns whether a check without an error finishes the expression, so that no other check of the unit needs more
    /// of it than its type.
    pub const fn can_finish(&self) -> bool {
        self.role.is_some()
    }

    /// Returns whether only a finished check of the expression is of use. Nothing waits for a type that it gives.
    fn only_finishes(&self) -> bool {
        self.role == Some(SourceRole::Item) && self.patterns.is_empty()
    }
}

/// The types that the variables and the receivers of a unit have so far.
#[derive(Default)]
pub struct KnownTypes {
    variables: BTreeMap<LocalBindingSymbolId, PatternBindingTypeEntry>,
    patterns: BTreeMap<BoundPatternId, PatternCheckEntry>,
    receivers: HashMap<BoundExpressionId, TypeId>,
    /// The receivers whose checks are finished.
    finished_receivers: HashSet<BoundExpressionId>,
    /// The items of blocks whose checks are finished.
    finished_items: HashMap<BoundExpressionId, TypeId>,
}

impl KnownTypes {
    pub(crate) fn variable(&self, variable: LocalBindingSymbolId) -> Option<PatternBindingTypeEntry> {
        self.variables.get(&variable).copied()
    }

    pub(crate) fn pattern(&self, pattern: BoundPatternId) -> Option<PatternCheckEntry> {
        self.patterns.get(&pattern).copied()
    }

    pub(crate) fn receiver(&self, receiver: BoundExpressionId) -> Option<TypeId> {
        self.receivers.get(&receiver).copied()
    }

    pub(crate) fn finished_receiver(&self, receiver: BoundExpressionId) -> Option<TypeId> {
        self.finished_receivers.contains(&receiver).then(|| self.receivers[&receiver])
    }

    pub(crate) fn finished_item(&self, item: BoundExpressionId) -> Option<TypeId> {
        self.finished_items.get(&item).copied()
    }
}

/// Puts the parts of a unit in the order of their checks. Every expression comes after the ones whose types it uses and
/// after the parts inside it, so it needs only one check.
pub struct TypeOrder {
    sources: Vec<Option<TypeSource>>,
    /// How many types and parts each source still waits for.
    missing: Vec<usize>,
    /// The sources that wait for each variable.
    uses: BTreeMap<LocalBindingSymbolId, Vec<usize>>,
    /// The sources that wait for each part.
    outer: HashMap<BoundExpressionId, Vec<usize>>,
    ready: BTreeSet<usize>,
    types: KnownTypes,
}

impl TypeOrder {
    /// Collects the expressions of a unit that get their own checks.
    pub fn new<C>(request: CheckerUnitView<'_, C>, input: &ExpressionCheckInput) -> Self
    where
        C: CheckerRequestContext + ?Sized,
    {
        let mut patterns = BTreeMap::<_, Vec<_>>::new();

        for source in pattern_sources(request) {
            patterns.entry(source.value).or_default().push(source);
        }

        let receivers = request
            .expressions()
            .filter_map(|(_, expression)| checked_receiver(request.view(), expression))
            .collect::<HashSet<_>>();

        let items = items(request);

        for expression in receivers.iter().chain(&items) {
            patterns.entry(*expression).or_default();
        }

        let mut order = Self {
            sources: Vec::with_capacity(patterns.len()),
            missing: Vec::with_capacity(patterns.len()),
            uses: BTreeMap::new(),
            outer: HashMap::new(),
            ready: BTreeSet::new(),
            types: KnownTypes::default(),
        };

        // What the parts before an expression contain is known when the expression has its turn.
        let mut parts = HashSet::new();
        let has_result_type = input.callable_result_type().is_some();

        for (index, (expression, patterns)) in patterns.into_iter().enumerate() {
            let contents = SourceContents::of(request, expression, &parts, has_result_type);

            let role = if !contents.is_self_contained {
                None
            } else if receivers.contains(&expression) {
                Some(SourceRole::Receiver)
            } else {
                items.contains(&expression).then_some(SourceRole::Item)
            };

            if role.is_some() {
                parts.insert(expression);
            }

            let missing = contents.variables.len() + contents.parts.len();

            order.missing.push(missing);

            order.sources.push(Some(TypeSource {
                expression,
                patterns,
                role,
                has_unfinished_part: false,
            }));

            if missing == 0 {
                order.ready.insert(index);
            }

            for variable in contents.variables {
                order.uses.entry(variable).or_default().push(index);
            }

            for part in contents.parts {
                order.outer.entry(part).or_default().push(index);
            }
        }

        order
    }

    /// Takes the next expression to check. An expression that waits for a type that never comes is last. The type of a
    /// receiver then never comes either, so it has no turn.
    pub fn next_source(&mut self) -> Option<TypeSource> {
        while let Some(index) = self.ready.pop_first() {
            let source = self.sources[index].take()?;

            // The check of the whole unit repeats the unfinished part and with it this one.
            if source.only_finishes() && source.has_unfinished_part {
                self.leave_unfinished(&source, None);

                continue;
            }

            return Some(source);
        }

        self.sources
            .iter_mut()
            .find(|source| source.as_ref().is_some_and(|source| !source.patterns.is_empty()))?
            .take()
    }

    /// Adds the type of a source whose check is finished.
    pub fn finish(&mut self, source: &TypeSource, ty: TypeId) {
        match source.role {
            Some(SourceRole::Receiver) => {
                self.types.receivers.insert(source.expression, ty);
                self.types.finished_receivers.insert(source.expression);
            }
            Some(SourceRole::Item) => {
                self.types.finished_items.insert(source.expression, ty);
            }
            None => panic!("something around {:?} can change what it means", source.expression),
        }

        let outer = self.outer.remove(&source.expression).unwrap_or_default();

        self.provide(outer);
    }

    /// Lets the check of something around a source repeat its check. `ty` is the type of the source, when it has one
    /// without an error.
    pub fn leave_unfinished(&mut self, source: &TypeSource, ty: Option<TypeId>) {
        match (source.role, ty) {
            (Some(SourceRole::Receiver), Some(ty)) => {
                self.types.receivers.insert(source.expression, ty);
            }
            (Some(SourceRole::Item), _) => {}
            _ => return,
        }

        let outer = self.outer.remove(&source.expression).unwrap_or_default();

        for &outer in &outer {
            if let Some(outer) = &mut self.sources[outer] {
                outer.has_unfinished_part = true;
            }
        }

        self.provide(outer);
    }

    /// Adds the types that the patterns of a source give to their variables.
    pub fn add_variables(&mut self, patterns: &CheckedPatterns) {
        self.types
            .patterns
            .extend(patterns.patterns().iter().map(|entry| (entry.pattern(), *entry)));

        for entry in patterns.binding_types() {
            self.types.variables.insert(entry.binding(), *entry);

            let uses = self.uses.remove(&entry.binding()).unwrap_or_default();

            self.provide(uses);
        }
    }

    /// Lets some sources wait for one type or part less.
    fn provide(&mut self, sources: impl IntoIterator<Item = usize>) {
        for index in sources {
            self.missing[index] -= 1;

            if self.missing[index] == 0 && self.sources[index].is_some() {
                self.ready.insert(index);
            }
        }
    }

    /// Returns the types that are known so far.
    pub const fn types(&self) -> &KnownTypes {
        &self.types
    }
}

/// Returns the receiver of a member access or an index when it is a new value whose type only a check finds. Nothing
/// outside a receiver says what its type is. A part of another value isn't a receiver here, because how the program can
/// use it depends on that value.
fn checked_receiver(view: BoundUnitView<'_>, expression: &BoundExpression) -> Option<BoundExpressionId> {
    let receiver = match expression {
        BoundExpression::MemberAccess(member) => member.receiver(),
        BoundExpression::TraitQualifiedMember(member) => member.receiver(),
        BoundExpression::Structured(index)
            if matches!(
                index.kind(),
                BoundStructuredExpressionKind::ElementIndex | BoundStructuredExpressionKind::SliceIndex
            ) =>
        {
            *index.operands().first()?
        }
        _ => return None,
    };

    let needs_check = match view.expression(receiver)? {
        BoundExpression::Call(_) | BoundExpression::Await(_) => true,
        BoundExpression::Structured(structured) => matches!(
            structured.kind(),
            BoundStructuredExpressionKind::NullablePropagation | BoundStructuredExpressionKind::ResultPropagation
        ),
        _ => false,
    };

    needs_check.then_some(receiver)
}

/// Returns the initializers and the statements of a unit. An expression in a contract isn't one, because the contract
/// needs its value. Neither is a statement that is alone in its block, because there is nothing to keep apart from it.
fn items<C>(request: CheckerUnitView<'_, C>) -> HashSet<BoundExpressionId>
where
    C: CheckerRequestContext + ?Sized,
{
    let has_statements = matches!(request.root(), CheckerUnitRoot::CallableBody(_));
    let mut items = HashSet::new();

    for node in request.nodes() {
        let AnyBoundNodeId::Block(block) = node else {
            continue;
        };

        let block = request.view().block(block).expect("a visited block is committed").items();
        let has_statements = has_statements && block.len() > 1;

        items.extend(block.iter().filter_map(|item| match item {
            BoundBlockItem::LocalBinding(binding) => Some(binding.initializer()),
            BoundBlockItem::Expression(expression) => has_statements.then_some(*expression),
            BoundBlockItem::LocalConstant(_) => None,
        }));
    }

    items
}

/// What an expression uses, apart from what the parts inside it use.
struct SourceContents {
    variables: BTreeSet<LocalBindingSymbolId>,
    /// The expressions inside that get their own checks.
    parts: Vec<BoundExpressionId>,
    /// Whether nothing inside leaves the expression with a value or ends something around it.
    is_self_contained: bool,
}

impl SourceContents {
    fn of<C>(
        request: CheckerUnitView<'_, C>,
        source: BoundExpressionId,
        parts: &HashSet<BoundExpressionId>,
        has_result_type: bool,
    ) -> Self
    where
        C: CheckerRequestContext + ?Sized,
    {
        let view = request.view();
        let mut nodes = view.nodes(source);
        let mut targets = Vec::new();

        let mut contents = Self {
            variables: BTreeSet::new(),
            parts: Vec::new(),
            is_self_contained: true,
        };

        while let Some(node) = nodes.next() {
            match node {
                AnyBoundNodeId::Expression(id) if id != source && parts.contains(&id) => {
                    contents.parts.push(id);
                    nodes.skip_children();
                }
                AnyBoundNodeId::Expression(id) => {
                    contents.variables.extend(pattern_binding_reference(request, id));

                    let Some(BoundExpression::ControlTransfer(transfer)) = view.expression(id) else {
                        continue;
                    };

                    match transfer.kind() {
                        BoundControlTransferKind::Yield | BoundControlTransferKind::Break => {
                            targets.push(transfer.target());
                        }
                        // Without a declared result, all returned values together say what the type is.
                        BoundControlTransferKind::Return => contents.is_self_contained &= has_result_type,
                        BoundControlTransferKind::Continue => {}
                    }
                }
                AnyBoundNodeId::Block(_) | AnyBoundNodeId::Pattern(_) | AnyBoundNodeId::CallableBody(_) => {}
            }
        }

        contents.is_self_contained &= targets.is_empty() || {
            let inner = transfer_targets(view, source, parts);

            targets
                .iter()
                .all(|target| target.is_some_and(|target| inner.contains(&target)))
        };

        contents
    }
}

/// Returns the blocks, loops and generators in an expression that a `yield` or a `break` can have as its target. Nothing
/// outside a part has a target inside it.
fn transfer_targets(
    view: BoundUnitView<'_>,
    source: BoundExpressionId,
    parts: &HashSet<BoundExpressionId>,
) -> HashSet<SyntaxAnchor> {
    let mut targets = HashSet::new();
    let mut nodes = view.nodes(source);

    while let Some(node) = nodes.next() {
        match node {
            AnyBoundNodeId::Block(block) => {
                let block = view.block(block).expect("a visited block is committed");

                targets.insert(block.origin().source_anchor());
            }
            AnyBoundNodeId::Expression(id) if id != source && parts.contains(&id) => nodes.skip_children(),
            AnyBoundNodeId::Expression(id) => {
                targets.insert(match view.expression(id).expect("a visited expression is committed") {
                    BoundExpression::Generator(generator) => generator.region(),
                    bound => bound.origin().source_anchor(),
                });
            }
            AnyBoundNodeId::Pattern(_) | AnyBoundNodeId::CallableBody(_) => {}
        }
    }

    targets
}
