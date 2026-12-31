use std::collections::{BTreeMap, BTreeSet};

use bray_bound_tree::{
    AnyBoundNodeId, BoundControlTransferKind, BoundExpression, BoundExpressionId, BoundPatternId,
    BoundStructuredExpressionKind, BoundUnitView, CheckedPatterns, PatternBindingTypeEntry, PatternCheckEntry,
};
use bray_symbols::{LocalBindingSymbolId, TypeId};
use hashbrown::HashMap;

use super::pattern_reference::pattern_binding_reference;
use crate::typing::pattern::pattern_sources;
use crate::{CheckerRequestContext, CheckerUnitView, PatternSource};

/// An expression whose type the rest of the unit waits for: one that gives variables their types, such as the
/// initializer of a `let`, or a receiver, such as `a.b()` in `a.b().c()`.
pub struct TypeSource {
    expression: BoundExpressionId,
    patterns: Vec<PatternSource>,
    is_receiver: bool,
    is_self_contained: bool,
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

    /// Returns whether the rest of the unit can't change what the expression means. It can when a `yield` or a `break`
    /// inside gives a value to something outside.
    pub const fn is_self_contained(&self) -> bool {
        self.is_self_contained
    }
}

/// The types that the variables and the receivers of a unit have so far.
#[derive(Default)]
pub struct KnownTypes {
    variables: BTreeMap<LocalBindingSymbolId, PatternBindingTypeEntry>,
    patterns: BTreeMap<BoundPatternId, PatternCheckEntry>,
    receivers: HashMap<BoundExpressionId, TypeId>,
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
}

/// Finds the types of the variables and the receivers of a unit, one after another. Every expression comes after the ones
/// whose types it uses, so it needs only one check.
pub struct TypeOrder {
    sources: Vec<Option<TypeSource>>,
    /// How many types each source still waits for.
    missing: Vec<usize>,
    /// The sources that wait for each variable.
    uses: BTreeMap<LocalBindingSymbolId, Vec<usize>>,
    /// The sources that wait for each receiver.
    outer: HashMap<BoundExpressionId, Vec<usize>>,
    ready: BTreeSet<usize>,
    types: KnownTypes,
}

impl TypeOrder {
    /// Collects the expressions of a unit whose types others wait for.
    pub fn new<C>(request: CheckerUnitView<'_, C>) -> Self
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
            .collect::<BTreeSet<_>>();

        for receiver in &receivers {
            patterns.entry(*receiver).or_default();
        }

        let mut order = Self {
            sources: Vec::with_capacity(patterns.len()),
            missing: Vec::with_capacity(patterns.len()),
            uses: BTreeMap::new(),
            outer: HashMap::new(),
            ready: BTreeSet::new(),
            types: KnownTypes::default(),
        };

        // What the receivers before an expression contain is known when the expression has its turn.
        let mut self_contained = BTreeSet::new();

        for (index, (expression, patterns)) in patterns.into_iter().enumerate() {
            let contents = SourceContents::of(request, expression, &self_contained);
            let is_receiver = receivers.contains(&expression);

            if is_receiver && contents.is_self_contained {
                self_contained.insert(expression);
            }

            let missing = contents.variables.len() + contents.receivers.len();

            order.missing.push(missing);

            order.sources.push(Some(TypeSource {
                expression,
                patterns,
                is_receiver,
                is_self_contained: contents.is_self_contained,
            }));

            if missing == 0 {
                order.ready.insert(index);
            }

            for variable in contents.variables {
                order.uses.entry(variable).or_default().push(index);
            }

            for receiver in contents.receivers {
                order.outer.entry(receiver).or_default().push(index);
            }
        }

        order
    }

    /// Takes the next expression to check. An expression that waits for a type that never comes is last. The type of a
    /// receiver then never comes either, so it has no turn.
    pub fn next_source(&mut self) -> Option<TypeSource> {
        if let Some(index) = self.ready.pop_first() {
            return self.sources[index].take();
        }

        self.sources
            .iter_mut()
            .find(|source| source.as_ref().is_some_and(|source| !source.patterns.is_empty()))?
            .take()
    }

    /// Adds the type of a source, which has no error.
    pub fn add_type(&mut self, source: &TypeSource, ty: TypeId) {
        if !source.is_receiver || !source.is_self_contained {
            return;
        }

        self.types.receivers.insert(source.expression, ty);

        let outer = self.outer.remove(&source.expression).unwrap_or_default();

        self.provide_type(outer);
    }

    /// Adds the types that the patterns of a source give to their variables.
    pub fn add_variables(&mut self, patterns: &CheckedPatterns) {
        self.types
            .patterns
            .extend(patterns.patterns().iter().map(|entry| (entry.pattern(), *entry)));

        for entry in patterns.binding_types() {
            self.types.variables.insert(entry.binding(), *entry);

            let uses = self.uses.remove(&entry.binding()).unwrap_or_default();

            self.provide_type(uses);
        }
    }

    /// Lets some sources wait for one type less.
    fn provide_type(&mut self, sources: impl IntoIterator<Item = usize>) {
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

/// What an expression uses, apart from what its self-contained receivers use.
struct SourceContents {
    variables: BTreeSet<LocalBindingSymbolId>,
    receivers: Vec<BoundExpressionId>,
    is_self_contained: bool,
}

impl SourceContents {
    fn of<C>(
        request: CheckerUnitView<'_, C>,
        source: BoundExpressionId,
        self_contained: &BTreeSet<BoundExpressionId>,
    ) -> Self
    where
        C: CheckerRequestContext + ?Sized,
    {
        let view = request.view();
        let mut inner_targets = BTreeSet::new();
        let mut nodes = view.nodes(source);

        let mut contents = Self {
            variables: BTreeSet::new(),
            receivers: Vec::new(),
            is_self_contained: true,
        };

        while let Some(node) = nodes.next() {
            match node {
                AnyBoundNodeId::Block(block) => {
                    let block = view.block(block).expect("a visited block is committed");

                    inner_targets.insert(block.origin().source_anchor());
                }
                AnyBoundNodeId::Expression(id) if id != source && self_contained.contains(&id) => {
                    contents.receivers.push(id);
                    nodes.skip_children();
                }
                AnyBoundNodeId::Expression(id) => {
                    contents.variables.extend(pattern_binding_reference(request, id));

                    match view.expression(id).expect("a visited expression is committed") {
                        BoundExpression::Generator(generator) => {
                            inner_targets.insert(generator.region());
                        }
                        BoundExpression::ControlTransfer(transfer)
                            if transfer.operand().is_some()
                                && matches!(
                                    transfer.kind(),
                                    BoundControlTransferKind::Yield | BoundControlTransferKind::Break
                                ) =>
                        {
                            contents.is_self_contained &=
                                transfer.target().is_some_and(|target| inner_targets.contains(&target));
                        }
                        bound => {
                            inner_targets.insert(bound.origin().source_anchor());
                        }
                    }
                }
                AnyBoundNodeId::Pattern(_) | AnyBoundNodeId::CallableBody(_) => {}
            }
        }

        contents
    }
}
