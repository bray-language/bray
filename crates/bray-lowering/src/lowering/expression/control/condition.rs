use bray_bound_tree::{
    BoundBlockId, BoundExpression, BoundExpressionId, BoundOperator, BoundStructuredExpression,
    BoundStructuredExpressionKind,
};
use bray_ir::{MirBlockId, MirBlockKind, MirEdge, MirImmediateValue, MirOperand, MirTerminatorKind};
use bray_symbols::ConstantValueKind;

use super::super::super::LoweringError;
use super::super::super::block::LoweredExpression;
use super::super::super::lowerer::Lowerer;

/// Which of its two blocks control can get to after a condition.
#[derive(Clone, Copy, Default)]
pub(super) struct ConditionOutcome {
    pub(super) matched: bool,
    pub(super) unmatched: bool,
}

impl ConditionOutcome {
    /// Whether the condition ends at all.
    pub(super) const fn is_decided(self) -> bool {
        self.matched || self.unmatched
    }
}

impl Lowerer<'_> {
    /// Lowers one entry of a clause. What comes after it runs only where the entry holds.
    ///
    /// The clause of a lambda or a callable type also binds the guards of the `when` groups around it. They hold where
    /// the callable starts and are units of their own, so the clause doesn't evaluate them.
    pub(in crate::lowering) fn lower_clause_entry(
        &mut self,
        id: BoundExpressionId,
        current: MirBlockId,
    ) -> Result<LoweredExpression, LoweringError> {
        let source = self.expression_source(id);

        let entry = self.input.unit().view().expression(id).expect("a clause has its entries");

        let clause = self.input.unit().key().source();

        if !clause.range().contains_range(entry.origin().source_anchor().range()) {
            return Ok(LoweredExpression::continuing(current, None, source));
        }

        if let BoundExpression::Structured(entry) = entry
            && entry.kind() == BoundStructuredExpressionKind::Assertion
        {
            return self.lower_clause_entry(entry.operands()[0], current);
        }

        let scope = self.begin_condition_scope(id);

        let [holds, fails] = [
            self.builder
                .push_block(Self::retained_source(&source), MirBlockKind::Ordinary)?,
            self.builder
                .push_block(Self::retained_source(&source), MirBlockKind::Ordinary)?,
        ];

        let decided = self.lower_condition(id, current, holds, fails)?.is_decided();

        self.finish_unreachable_blocks(&[fails], &source)?;

        let completed = match scope {
            Some(scope) if decided => self.finish_scope(scope.into(), holds, &source, id.into())?,
            _ => holds,
        };

        if scope.is_some() {
            self.active_scopes.pop();
        }

        if !decided {
            self.finish_unreachable_blocks(&[holds], &source)?;

            return Ok(LoweredExpression::terminated(source));
        }

        Ok(LoweredExpression::continuing(completed, None, source))
    }

    pub(super) fn lower_condition(
        &mut self,
        id: BoundExpressionId,
        current: MirBlockId,
        matched: MirBlockId,
        unmatched: MirBlockId,
    ) -> Result<ConditionOutcome, LoweringError> {
        let expression = self
            .input
            .unit()
            .view()
            .expression(id)
            .unwrap_or_else(|| panic!("lowering contract violation: MissingBoundNode {value:?}", value = id));

        if let BoundExpression::Structured(condition) = expression
            && condition.kind() == BoundStructuredExpressionKind::Condition
        {
            let [operand] = condition.operands() else {
                panic!("lowering contract violation: UnsupportedExpression {value:?}", value = id);
            };

            return self.lower_condition(*operand, current, matched, unmatched);
        }

        if let BoundExpression::Unary(unary) = expression
            && unary.operator() == BoundOperator::LogicalNot
        {
            let [operand] = unary.operands() else {
                panic!("checked logical negation {id:?} has one operand");
            };

            let negated = self.lower_condition(*operand, current, unmatched, matched)?;

            return Ok(ConditionOutcome {
                matched: negated.unmatched,
                unmatched: negated.matched,
            });
        }

        if let BoundExpression::Binary(binary) = expression
            && matches!(binary.operator(), BoundOperator::LogicalAnd | BoundOperator::LogicalOr)
        {
            let [left, right] = binary.operands() else {
                panic!("lowering contract violation: UnsupportedExpression {value:?}", value = id);
            };

            let (left, right) = (*left, *right);

            let source = self.expression_source(id);

            let next = self
                .builder
                .push_block(Self::retained_source(&source), MirBlockKind::Ordinary)?;

            let is_conjunction = binary.operator() == BoundOperator::LogicalAnd;

            let left = if is_conjunction {
                self.lower_condition(left, current, next, unmatched)?
            } else {
                self.lower_condition(left, current, matched, next)?
            };

            let needs_right = if is_conjunction {
                left.matched
            } else {
                left.unmatched
            };

            let right = if needs_right {
                self.lower_condition(right, next, matched, unmatched)?
            } else {
                self.finish_unreachable_blocks(&[next], &source)?;

                ConditionOutcome::default()
            };

            return Ok(ConditionOutcome {
                matched: right.matched || (!is_conjunction && left.matched),
                unmatched: right.unmatched || (is_conjunction && left.unmatched),
            });
        }

        if let BoundExpression::Structured(test) = expression
            && test.kind() == BoundStructuredExpressionKind::PatternBinding
        {
            return self.lower_pattern_condition(id, test, current, matched, unmatched);
        }

        if let BoundExpression::Structured(test) = expression
            && test.kind() == BoundStructuredExpressionKind::PatternTest
        {
            return self.lower_scoped_pattern_condition(id, test, current, matched, unmatched);
        }

        let condition = self.lower_expression(id, current)?;

        let Some(current) = condition.block else {
            return Ok(ConditionOutcome::default());
        };

        let Some(value) = condition.value else {
            panic!("lowering contract violation: MissingOperationResult {value:?}", value = id);
        };

        let known = self.known_condition(&value);

        let terminator = match known {
            Some(true) => MirTerminatorKind::Goto(MirEdge::new(matched, [])),
            Some(false) => MirTerminatorKind::Goto(MirEdge::new(unmatched, [])),
            None => MirTerminatorKind::Branch {
                condition: value,
                then_edge: MirEdge::new(matched, []),
                else_edge: MirEdge::new(unmatched, []),
            },
        };

        self.builder.set_terminator(current, condition.source, terminator);

        Ok(ConditionOutcome {
            matched: known != Some(false),
            unmatched: known != Some(true),
        })
    }

    /// Lowers a condition together with the scope of its bindings.
    ///
    /// The scope is over in `unmatched`. It stays active for what `matched` leads to, so the caller ends the returned
    /// scope there.
    pub(super) fn lower_scoped_condition(
        &mut self,
        id: BoundExpressionId,
        current: MirBlockId,
        matched: MirBlockId,
        unmatched: MirBlockId,
        source: &bray_ir::MirSourceAnchor,
    ) -> Result<(Option<BoundBlockId>, ConditionOutcome), LoweringError> {
        let scope = self.begin_condition_scope(id);

        let Some(scope) = scope.filter(|scope| self.scope_has_cleanup((*scope).into())) else {
            let outcome = self.lower_condition(id, current, matched, unmatched)?;

            if let Some(scope) = scope {
                self.end_scopes(unmatched, &[scope.into()]);
            }

            return Ok((scope, outcome));
        };

        let mut failures = Vec::new();

        let outcome = self.lower_conjuncts(id, current, matched, &mut failures)?;

        if !outcome.is_decided() {
            self.finish_unreachable_blocks(&failures, source)?;

            return Ok((Some(scope), outcome));
        }

        // Each failure ends the scope on its own, because only there it's known what the values of the scope are. The
        // failure of `let ?value = next()` leaves `none`, for example.
        for failure in failures {
            self.finish_exit_to_block(failure, source, self.active_scopes.len() - 1, unmatched, None, id.into())?;
        }

        Ok((Some(scope), outcome))
    }

    /// Lowers the parts that `&&` joins in a condition. Each part leads to a block of its own when it doesn't hold.
    fn lower_conjuncts(
        &mut self,
        id: BoundExpressionId,
        current: MirBlockId,
        matched: MirBlockId,
        failures: &mut Vec<MirBlockId>,
    ) -> Result<ConditionOutcome, LoweringError> {
        let expression = self
            .input
            .unit()
            .view()
            .expression(id)
            .expect("a checked condition is committed");

        let source = self.source(expression.origin());

        match expression {
            BoundExpression::Structured(condition) if condition.kind() == BoundStructuredExpressionKind::Condition => {
                let [operand] = condition.operands() else {
                    panic!("checked condition {id:?} has one operand");
                };

                self.lower_conjuncts(*operand, current, matched, failures)
            }
            BoundExpression::Binary(binary) if binary.operator() == BoundOperator::LogicalAnd => {
                let [left, right] = binary.operands() else {
                    panic!("checked conjunction {id:?} has two operands");
                };

                let (left, right) = (*left, *right);

                let next = self
                    .builder
                    .push_block(Self::retained_source(&source), MirBlockKind::Ordinary)?;

                let left = self.lower_conjuncts(left, current, next, failures)?;

                if !left.matched {
                    self.finish_unreachable_blocks(&[next], &source)?;

                    return Ok(left);
                }

                let right = self.lower_conjuncts(right, next, matched, failures)?;

                Ok(ConditionOutcome {
                    matched: right.matched,
                    unmatched: left.unmatched || right.unmatched,
                })
            }
            _ => {
                let failure = self.builder.push_block(source, MirBlockKind::Ordinary)?;

                failures.push(failure);

                self.lower_condition(id, current, matched, failure)
            }
        }
    }

    fn begin_condition_scope(&mut self, id: BoundExpressionId) -> Option<BoundBlockId> {
        let Some(BoundExpression::Structured(test)) = self.input.unit().view().expression(id) else {
            return None;
        };

        if test.kind() != BoundStructuredExpressionKind::Condition {
            return None;
        }

        let [scope] = test.blocks() else {
            panic!("lowering contract violation: UnsupportedExpression {value:?}", value = id);
        };

        let scope = *scope;

        self.active_scopes.push(scope.into());

        Some(scope)
    }

    fn lower_pattern_condition(
        &mut self,
        id: BoundExpressionId,
        test: &BoundStructuredExpression,
        current: MirBlockId,
        matched: MirBlockId,
        unmatched: MirBlockId,
    ) -> Result<ConditionOutcome, LoweringError> {
        let ([subject_id], [pattern]) = (test.operands(), test.patterns()) else {
            panic!("lowering contract violation: UnsupportedExpression {value:?}", value = id);
        };

        let subject = self.lower_expression(*subject_id, current)?;
        let subject = self.materialize_match_subject(*subject_id, subject)?;

        let Some(current) = subject.block else {
            return Ok(ConditionOutcome::default());
        };

        let Some(value) = subject.value else {
            panic!(
                "lowering contract violation: MissingOperationResult {value:?}",
                value = *subject_id
            );
        };

        self.lower_pattern_branch(*pattern, value, current, matched, unmatched)?;

        Ok(ConditionOutcome {
            matched: self.builder.is_reachable(current, matched),
            unmatched: self.builder.is_reachable(current, unmatched),
        })
    }

    pub(super) fn finish_unreachable_blocks(
        &mut self,
        blocks: &[MirBlockId],
        source: &bray_ir::MirSourceAnchor,
    ) -> Result<(), LoweringError> {
        for block in blocks {
            self.builder
                .set_terminator(*block, Self::retained_source(source), MirTerminatorKind::Unreachable);
        }

        Ok(())
    }

    pub(super) fn lower_pattern_test(
        &mut self,
        id: BoundExpressionId,
        expression: &BoundStructuredExpression,
        current: MirBlockId,
    ) -> Result<LoweredExpression, LoweringError> {
        let source = self.source(expression.origin());

        let matched = self
            .builder
            .push_block(Self::retained_source(&source), MirBlockKind::Ordinary)?;

        let unmatched = self
            .builder
            .push_block(Self::retained_source(&source), MirBlockKind::Ordinary)?;

        let outcome = self.lower_scoped_pattern_condition(id, expression, current, matched, unmatched)?;

        if !outcome.is_decided() {
            self.finish_unreachable_blocks(&[matched, unmatched], &source)?;

            return Ok(LoweredExpression::terminated(source));
        }

        let (join, result, ty) = self.push_result_join(id, expression.origin())?;

        for (block, value) in [(matched, true), (unmatched, false)] {
            let value = Self::immediate_operand(ty, MirImmediateValue::Boolean(value));

            self.builder.set_terminator(
                block,
                Self::retained_source(&source),
                MirTerminatorKind::Goto(MirEdge::new(join, [value])),
            );
        }

        Ok(LoweredExpression::continuing(join, Some(MirOperand::Value(result)), source))
    }

    /// Branches on a pattern test whose bindings end with the test.
    fn lower_scoped_pattern_condition(
        &mut self,
        id: BoundExpressionId,
        test: &BoundStructuredExpression,
        current: MirBlockId,
        matched: MirBlockId,
        unmatched: MirBlockId,
    ) -> Result<ConditionOutcome, LoweringError> {
        let source = self.source(test.origin());

        let [scope] = test.blocks() else {
            panic!("lowering contract violation: UnsupportedExpression {value:?}", value = id);
        };

        let depth = self.active_scopes.len();

        self.active_scopes.push((*scope).into());

        let holds = self
            .builder
            .push_block(Self::retained_source(&source), MirBlockKind::Ordinary)?;

        let fails = self
            .builder
            .push_block(Self::retained_source(&source), MirBlockKind::Ordinary)?;

        let outcome = self.lower_pattern_condition(id, test, current, holds, fails)?;

        for (block, target) in [(holds, matched), (fails, unmatched)] {
            if outcome.is_decided() {
                self.finish_exit_to_block(block, &source, depth, target, None, id.into())?;
            } else {
                self.finish_unreachable_blocks(&[block], &source)?;
            }
        }

        self.active_scopes.pop();

        Ok(outcome)
    }

    pub(super) fn known_condition(&self, operand: &MirOperand) -> Option<bool> {
        let MirOperand::Constant { value, .. } = operand else {
            return None;
        };

        let data = self.input.semantic_values().constant_value_data(*value);

        match data.kind() {
            ConstantValueKind::Boolean(value) => Some(*value),
            _ => None,
        }
    }
}
