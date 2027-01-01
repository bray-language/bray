use std::sync::Arc;

use bray_compiler_known::NumericRepresentationKind;
use bray_declarations::SyntaxAnchor;
use bray_symbols::LocalBindingSymbolId;
use hashbrown::HashMap;

use crate::{
    BoundBlock, BoundBlockId, BoundBlockItem, BoundCallableBody, BoundCallableBodyId, BoundCallableBodyKind,
    BoundControlTransferKind, BoundExpression, BoundExpressionId, BoundOperator, BoundPattern, BoundPatternId,
    BoundStructuredExpressionKind, BoundUnitId, BoundUnitKey, BoundUnitView,
};

/// Immutable bound nodes for one checked semantic unit.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct BoundTree {
    unit: BoundUnitId,
    expressions: Arc<[BoundExpression]>,
    expression_parents: Arc<[Option<BoundExpressionId>]>,
    /// The kind of number that each expression gives when it consists of number literals.
    literal_numbers: Arc<[Option<NumericRepresentationKind>]>,
    patterns: Arc<[BoundPattern]>,
    blocks: Arc<[BoundBlock]>,
    callable_bodies: Arc<[BoundCallableBody]>,
    /// The initializer of each immutable binding that takes its whole value, in binding order.
    immutable_initializers: Arc<[(LocalBindingSymbolId, BoundExpressionId)]>,
}

impl BoundTree {
    pub(crate) fn new(
        unit: BoundUnitId,
        expressions: Vec<BoundExpression>,
        patterns: Vec<BoundPattern>,
        blocks: Vec<BoundBlock>,
        callable_bodies: Vec<BoundCallableBody>,
    ) -> Self {
        let expression_parents = expression_parents(unit, &expressions);
        let literal_numbers = literal_numbers(&expressions, &blocks);

        let mut tree = Self {
            unit,
            expressions: expressions.into(),
            expression_parents: expression_parents.into(),
            literal_numbers: literal_numbers.into(),
            patterns: patterns.into(),
            blocks: blocks.into(),
            callable_bodies: callable_bodies.into(),
            immutable_initializers: Arc::default(),
        };

        tree.immutable_initializers = tree.find_immutable_initializers().into();

        tree
    }

    /// Returns the semantic unit owning every node in this tree.
    pub const fn unit(&self) -> BoundUnitId {
        self.unit
    }

    /// Returns the expression identified within this tree, when present.
    pub fn expression(&self, id: BoundExpressionId) -> Option<&BoundExpression> {
        self.entry(id.unit(), id.to_index(), &self.expressions)
    }

    /// Returns committed expressions with their exact unit-local IDs.
    pub fn expressions(&self) -> impl ExactSizeIterator<Item = (BoundExpressionId, &BoundExpression)> {
        unit_entries(self.unit, &self.expressions, BoundExpressionId::from_slot)
    }

    /// Returns the direct expression parent of one expression, when it has one.
    pub fn expression_parent(&self, id: BoundExpressionId) -> Option<BoundExpressionId> {
        self.entry(id.unit(), id.to_index(), &self.expression_parents)
            .copied()
            .flatten()
    }

    /// Returns the kind of number that an expression gives when it consists of number literals, such as `1 + 2` or
    /// `if ready { yield 1; } else { yield 2; }`. The context of such an expression decides its type.
    pub fn literal_number(&self, id: BoundExpressionId) -> Option<NumericRepresentationKind> {
        self.entry(id.unit(), id.to_index(), &self.literal_numbers).copied().flatten()
    }

    /// Returns the pattern identified within this tree, when present.
    pub fn pattern(&self, id: BoundPatternId) -> Option<&BoundPattern> {
        self.entry(id.unit(), id.to_index(), &self.patterns)
    }

    /// Returns committed patterns with their exact unit-local IDs.
    pub fn patterns(&self) -> impl ExactSizeIterator<Item = (BoundPatternId, &BoundPattern)> {
        unit_entries(self.unit, &self.patterns, BoundPatternId::from_slot)
    }

    /// Returns the block identified within this tree, when present.
    pub fn block(&self, id: BoundBlockId) -> Option<&BoundBlock> {
        self.entry(id.unit(), id.to_index(), &self.blocks)
    }

    /// Returns blocks with their unit-local identities.
    pub fn blocks(&self) -> impl ExactSizeIterator<Item = (BoundBlockId, &BoundBlock)> {
        unit_entries(self.unit, &self.blocks, BoundBlockId::from_slot)
    }

    /// Returns whether an error in the source left a part of the tree incomplete.
    pub fn is_recovered(&self) -> bool {
        self.expressions.iter().any(BoundExpression::is_recovered)
            || self.blocks.iter().any(BoundBlock::is_recovered)
            || self
                .callable_bodies
                .iter()
                .any(|body| matches!(body.kind(), BoundCallableBodyKind::Error(_)))
    }

    /// Returns each binding pattern and the expression supplying its subject.
    fn binding_subjects(&self) -> Vec<(BoundPatternId, BoundExpressionId)> {
        let mut subjects = Vec::new();

        for (_, block) in self.blocks() {
            for item in block.items() {
                if let BoundBlockItem::LocalBinding(binding) = item {
                    subjects.push((binding.pattern(), binding.initializer()));
                }
            }
        }

        for (_, expression) in self.expressions() {
            match expression {
                BoundExpression::Structured(value) if value.kind() == BoundStructuredExpressionKind::PatternBinding => {
                    if let Some(subject) = value.operands().first() {
                        subjects.extend(value.patterns().iter().map(|pattern| (*pattern, *subject)));
                    }
                }
                BoundExpression::For(value) => subjects.push((value.pattern(), value.source())),
                BoundExpression::Generator(value) => subjects.push((value.pattern(), value.source())),
                BoundExpression::Match(value) => {
                    subjects.extend(value.arms().iter().map(|arm| (arm.pattern(), value.subject())));
                }
                _ => {}
            }
        }

        subjects
    }

    /// Returns the expression whose exact value an immutable binding holds.
    pub fn immutable_initializer(&self, binding: LocalBindingSymbolId) -> Option<BoundExpressionId> {
        self.immutable_initializers
            .binary_search_by_key(&binding, |(binding, _)| *binding)
            .ok()
            .map(|index| self.immutable_initializers[index].1)
    }

    /// Returns the expression that gives a local its type: its initializer, or the source of the loop that declares it. A
    /// local with a declared type has none.
    pub fn type_source(&self, binding: LocalBindingSymbolId) -> Option<BoundExpressionId> {
        let declares = |pattern: BoundPatternId| {
            self.pattern(pattern).is_some_and(|pattern| {
                pattern.kind() == crate::BoundPatternKind::Binding && pattern.bindings() == [binding]
            })
        };

        let is_declared = self.blocks.iter().flat_map(|block| block.items()).any(|item| {
            matches!(
                item,
                BoundBlockItem::LocalBinding(local) if local.declared_type().is_some() && declares(local.pattern())
            )
        });

        if is_declared {
            return None;
        }

        self.binding_subjects()
            .into_iter()
            .find(|(pattern, _)| declares(*pattern))
            .map(|(_, source)| source)
    }

    /// Only whole immutable declaration bindings preserve their initializer's exact value.
    fn find_immutable_initializers(&self) -> Vec<(LocalBindingSymbolId, BoundExpressionId)> {
        let mut initializers = self
            .binding_subjects()
            .into_iter()
            .filter_map(|(id, initializer)| {
                let pattern = self.pattern(id).expect("bound subject retains its pattern");

                if pattern.mode() != crate::BoundPatternMode::Declaration
                    || pattern.kind() != crate::BoundPatternKind::Binding
                    || pattern.is_mutable()
                {
                    return None;
                }

                let [binding] = pattern.bindings() else {
                    return None;
                };

                Some((*binding, initializer))
            })
            .collect::<Vec<_>>();

        initializers.sort_unstable();

        initializers
    }

    /// Returns the callable body identified within this tree, when present.
    pub fn callable_body(&self, id: BoundCallableBodyId) -> Option<&BoundCallableBody> {
        self.entry(id.unit(), id.to_index(), &self.callable_bodies)
    }

    /// Returns a read-only view of this tree and its unit key.
    pub fn view<'tree>(&'tree self, key: &'tree BoundUnitKey) -> BoundUnitView<'tree> {
        BoundUnitView::published(self, key)
    }

    fn entry<'tree, T>(&self, unit: BoundUnitId, index: Option<usize>, entries: &'tree [T]) -> Option<&'tree T> {
        if unit != self.unit {
            return None;
        }

        index.and_then(|index| entries.get(index))
    }
}

fn expression_parents(unit: BoundUnitId, expressions: &[BoundExpression]) -> Vec<Option<BoundExpressionId>> {
    let mut parents = vec![None; expressions.len()];

    for (parent, expression) in unit_entries(unit, expressions, BoundExpressionId::from_slot) {
        for child in expression.child_expressions() {
            let Some(entry) = child.to_index().and_then(|index| parents.get_mut(index)) else {
                continue;
            };

            debug_assert!(entry.is_none(), "bound expressions have one direct parent");
            *entry = Some(parent);
        }
    }

    parents
}

/// Returns what [`BoundTree::literal_number`] says about each expression. Every expression comes after its parts, so one
/// pass is enough however deep a chain such as `1 + 2 + 3` gets.
fn literal_numbers(expressions: &[BoundExpression], blocks: &[BoundBlock]) -> Vec<Option<NumericRepresentationKind>> {
    let mut numbers = Vec::with_capacity(expressions.len());

    // What the `yield` and `break` expressions so far give the block or loop with an anchor.
    let mut transferred = HashMap::<SyntaxAnchor, Option<NumericRepresentationKind>>::new();

    for expression in expressions {
        let number = |id: &BoundExpressionId| {
            let index = id.to_index().expect("a committed expression has an index");

            *numbers.get(index).expect("an expression comes after its parts")
        };

        let number = match expression {
            BoundExpression::Literal(literal) => literal.kind().numeric_kind(),
            BoundExpression::Unary(unary)
                if matches!(
                    unary.operator(),
                    BoundOperator::Add | BoundOperator::Subtract | BoundOperator::BitwiseNot
                ) =>
            {
                unary.operands().first().and_then(number)
            }
            BoundExpression::Binary(binary)
                if !binary.operator().is_logical() && !binary.operator().is_comparison() =>
            {
                // A real and an imaginary part form a complex number.
                combined_number(binary.operands().iter().map(number), Some(NumericRepresentationKind::Complex))
            }
            BoundExpression::ControlTransfer(transfer) => {
                if let (
                    BoundControlTransferKind::Yield | BoundControlTransferKind::Break,
                    Some(target),
                    Some(operand),
                ) = (transfer.kind(), transfer.target(), transfer.operand())
                {
                    let given = number(&operand);

                    transferred
                        .entry(target)
                        .and_modify(|known| *known = known.filter(|known| given == Some(*known)))
                        .or_insert(given);
                }

                None
            }
            BoundExpression::Structured(boundary)
                if boundary.kind() == BoundStructuredExpressionKind::TrustBoundary =>
            {
                combined_number(boundary.operands().iter().map(number), None)
            }
            expression if expression.takes_transferred_values() => {
                let targets = expression
                    .child_blocks()
                    .map(|block| {
                        let index = block.to_index().expect("a committed block has an index");

                        blocks[index].origin()
                    })
                    .chain([expression.origin()])
                    .filter_map(|origin| transferred.get(&origin.source_anchor()).copied());

                combined_number(targets, None)
            }
            _ => None,
        };

        numbers.push(number);
    }

    numbers
}

/// Returns the kind of number that several values have in common, or `mixed` when each is a number of another kind.
fn combined_number(
    mut numbers: impl Iterator<Item = Option<NumericRepresentationKind>>,
    mixed: Option<NumericRepresentationKind>,
) -> Option<NumericRepresentationKind> {
    let first = numbers.next()??;

    numbers.try_fold(first, |known, other| {
        if other? == known {
            Some(known)
        } else {
            mixed
        }
    })
}

fn unit_entries<T, I>(
    unit: BoundUnitId,
    entries: &[T],
    make_id: impl Fn(BoundUnitId, u32) -> I,
) -> impl ExactSizeIterator<Item = (I, &T)> {
    entries.iter().enumerate().map(move |(index, entry)| {
        // BoundTreeBuilder rejects node counts that cannot be represented by IDs.
        let slot = u32::try_from(index).unwrap_or_else(|_| panic!("bound node slot must fit in u32"));

        (make_id(unit, slot), entry)
    })
}

#[cfg(test)]
mod tests {
    use crate::test_support::{error_expression, error_type, source_anchor};
    use crate::{BoundNodeOrigin, BoundPattern, BoundPatternKind, BoundPatternMode, BoundTreeBuilder, BoundUnitId};

    #[test]
    fn published_trees_are_send_and_sync() {
        fn assert_send_sync<T: Send + Sync>() {}

        assert_send_sync::<crate::BoundTree>();
    }

    #[test]
    fn published_trees_iterate_expressions_with_their_exact_ids() {
        let mut builder = BoundTreeBuilder::new(BoundUnitId::new(4));

        let first = builder
            .push_expression(error_expression())
            .unwrap_or_else(|error| panic!("first expression must fit: {error:?}"));

        let second = builder
            .push_expression(error_expression())
            .unwrap_or_else(|error| panic!("second expression must fit: {error:?}"));

        let tree = builder.finish();
        let entries = tree.expressions().map(|(id, _)| id).collect::<Vec<_>>();

        assert_eq!(entries, [first, second]);
    }

    #[test]
    fn published_trees_iterate_patterns_with_their_exact_ids() {
        let mut builder = BoundTreeBuilder::new(BoundUnitId::new(4));
        let origin = BoundNodeOrigin::source(source_anchor());

        let first = builder
            .push_pattern(error_pattern(origin))
            .unwrap_or_else(|error| panic!("first pattern must fit: {error:?}"));

        let second = builder
            .push_pattern(error_pattern(origin))
            .unwrap_or_else(|error| panic!("second pattern must fit: {error:?}"));

        let tree = builder.finish();
        let entries = tree.patterns().map(|(id, _)| id).collect::<Vec<_>>();

        assert_eq!(entries, [first, second]);
    }

    fn error_pattern(origin: BoundNodeOrigin) -> BoundPattern {
        BoundPattern::new(
            origin,
            error_type(),
            BoundPatternMode::Declaration,
            BoundPatternKind::Error,
            [],
            [],
        )
    }
}
