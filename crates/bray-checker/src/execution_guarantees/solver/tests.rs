use std::collections::BTreeSet;
use std::sync::Arc;

use bray_bound_tree::BoundOperator::{
    self as Operator, Add, Divide, Equal, LessEqual, LogicalAnd, LogicalNot, LogicalOr, Multiply, NotEqual, Remainder,
    Subtract,
};
use bray_bound_tree::StorageProjection;
use bray_symbols::{
    ConstantValueData, ConstantValueKind, PredicateInstanceData, PredicateSymbolId, StructFieldSymbolId, SymbolId,
    SymbolOrdinal,
};
use num_bigint::BigInt;

use super::super::{ExecutionCondition as Condition, ExecutionConditionKind as K, ValueName};
use super::types::ScalarType;
use super::{Range, ValueTypes};
use crate::flow::{BodyValueName, DenseIndex, MovePathId};
use crate::test_support::{empty_substitution, error_type, nullable_type, tuple_type};

/// An integer from 0 to 4.
const SMALL: u32 = 0;
/// An integer from 0 to 1023.
const LARGE: u32 = 10;
const BOOLEAN: u32 = 20;
const REAL: u32 = 40;

fn value(slot: u32) -> Condition {
    Condition::new(K::Input(ValueName::slot(slot)))
}

fn integer(value: i64) -> Condition {
    literal(ConstantValueKind::Integer(crate::constant::from_big_integer(BigInt::from(
        value,
    ))))
}

fn literal(value: ConstantValueKind) -> Condition {
    Condition::new(K::Literal(Arc::new(ConstantValueData::new(error_type(), value))))
}

fn is(operator: Operator, left: &Condition, right: &Condition) -> Condition {
    Condition::operation(operator, vec![left.clone(), right.clone()])
}

fn or(conditions: impl IntoIterator<Item = Condition>) -> Condition {
    Condition::operation(LogicalOr, conditions.into_iter().collect())
}

fn types() -> Arc<ValueTypes> {
    let types = [
        error_type(),
        tuple_type([]),
        nullable_type(nullable_type(tuple_type([]))),
        nullable_type(tuple_type([])),
    ];

    Arc::new(ValueTypes {
        names: [SMALL, LARGE, BOOLEAN, REAL]
            .into_iter()
            .zip(types)
            .flat_map(|(first, ty)| (first..first + 10).map(move |slot| (ValueName::slot(slot), ty)))
            .collect(),
        scalars: types
            .into_iter()
            .zip([
                ScalarType::Integer(Range::new(BigInt::ZERO, BigInt::from(4))),
                ScalarType::Integer(Range::new(BigInt::ZERO, BigInt::from(1023))),
                ScalarType::Boolean,
                ScalarType::Floating,
            ])
            .collect(),
        parts: [
            (record_type(), [(record_field(), types[1])].into()),
            (slice_type(), [(StorageProjection::AnyElement, types[1])].into()),
        ]
        .into(),
        ..ValueTypes::default()
    })
}

/// A struct with one integer field from 0 to 1023.
fn record_type() -> bray_symbols::TypeId {
    tuple_type([error_type()])
}

fn record_field() -> StorageProjection {
    StorageProjection::ProductField(StructFieldSymbolId::from_symbol_id(SymbolId::new(920)))
}

/// A slice of integers from 0 to 1023.
fn slice_type() -> bray_symbols::TypeId {
    tuple_type([tuple_type([])])
}

/// Chooses the same conditions in every run.
struct Choices(u64);

impl Choices {
    fn next(&mut self, count: u64) -> u64 {
        self.0 = self.0.wrapping_mul(0x5851_f42d_4c95_7f2d).wrapping_add(0x1405_7b7e_f767_814f);

        (self.0 >> 33) % count
    }

    fn number(&mut self, depth: u32) -> Condition {
        match self.next(if depth == 0 {
            4
        } else {
            10
        }) {
            0 => integer(i64::try_from(self.next(5)).expect("the choice is small")),
            choice @ 1..4 => value(SMALL + u32::try_from(choice).expect("the choice is small") - 1),
            choice => {
                let operator = [Add, Add, Subtract, Multiply, Divide, Remainder]
                    [usize::try_from(choice - 4).expect("the choice is small")];

                let left = self.number(depth - 1);

                // Facts that divide by zero can't hold, which the solver may find out in one order and not in another.
                let right = if matches!(operator, Divide | Remainder) {
                    is(Add, &value(SMALL + 1), &integer(1))
                } else {
                    self.number(depth - 1)
                };

                is(operator, &left, &right)
            }
        }
    }

    fn condition(&mut self) -> Condition {
        match self.next(10) {
            0 | 1 => or([self.condition(), self.condition()]),
            2 => Condition::operation(LogicalAnd, vec![self.condition(), self.condition()]),
            3 | 4 => is(NotEqual, &self.number(2), &self.number(2)),
            _ => is(LessEqual, &self.number(2), &self.number(2)),
        }
    }
}

#[test]
fn the_order_of_facts_does_not_matter() {
    let mut choices = Choices(2);

    for _ in 0..500 {
        let facts = (0..4).map(|_| choices.condition()).collect::<BTreeSet<_>>();
        let goal = choices.condition();
        let forward = facts.iter().map(|fact| (fact.clone(), true)).collect::<Vec<_>>();
        let backward = forward.iter().rev().cloned().collect();

        let [forward, backward] = [forward, backward].map(|facts: Vec<_>| {
            let mut graph = super::graph::Graph::new(types(), Arc::default());

            graph.go_to(&facts);

            graph.decide(&goal)
        });

        assert_eq!(forward, backward, "{facts:?} {goal:?}");
    }
}

#[test]
fn equal_values_have_quotients_that_differ_by_the_steps_between_them() {
    let [before, after] = [value(LARGE), value(LARGE + 1)];

    let [whole, rest] = [value(LARGE + 2), value(LARGE + 3)];

    let two = integer(2);

    let facts = [
        is(LessEqual, &two, &before),
        is(Equal, &after, &is(Subtract, &before, &two)),
        is(Equal, &whole, &is(Divide, &before, &two)),
        is(Equal, &rest, &is(Divide, &after, &two)),
    ]
    .map(|fact| (fact, true));

    let mut graph = super::graph::Graph::new(types(), Arc::default());

    graph.go_to(&facts);

    let one_less = is(Subtract, &whole, &integer(1));

    assert_eq!(graph.decide(&is(Equal, &one_less, &rest)), Some(true));
    assert_eq!(graph.decide(&is(Equal, &whole, &rest)), Some(false));
}

#[test]
fn quotients_differ_by_one_however_the_facts_relate_their_dividends() {
    let [larger, smaller, between] = [value(LARGE), value(LARGE + 1), value(LARGE + 2)];

    let two = integer(2);
    let next = is(Add, &smaller, &two);

    // None of these facts alone says by how much the dividends differ.
    let chain = vec![
        is(LessEqual, &larger, &between),
        is(LessEqual, &between, &next),
        is(LessEqual, &next, &larger),
    ];

    let values = vec![
        is(Equal, &larger, &integer(9)),
        is(Equal, &smaller, &integer(7)),
    ];

    let goal = is(
        Equal,
        &is(Divide, &larger, &two),
        &is(Add, &is(Divide, &smaller, &two), &integer(1)),
    );

    for facts in [chain, values] {
        for left_out in 0..=facts.len() {
            let known = facts
                .iter()
                .enumerate()
                .filter(|(index, _)| *index != left_out)
                .map(|(_, fact)| (fact.clone(), true))
                .chain([(is(LessEqual, &integer(0), &smaller), true)])
                .collect::<Vec<_>>();

            let mut graph = super::graph::Graph::new(types(), Arc::default());

            graph.go_to(&known);

            let is_known = left_out == facts.len();

            assert_eq!(graph.decide(&goal) == Some(true), is_known, "{facts:?} without {left_out}");
        }
    }
}

#[test]
fn a_slice_that_may_be_the_rest_of_another_one_has_one_of_their_elements() {
    let [before, after] = [0, 1]
        .map(MovePathId::from_index)
        .map(|path| Condition::new(K::BodyValue(BodyValueName::Entry(path), slice_type())));

    let is_cut = value(BOOLEAN);
    let same = |value: Condition| Condition::value_alias(after.clone(), value);
    let element = |slice: &Condition, index| slice.clone().project(StorageProjection::ElementFromStart(index));

    let [first, later] = [0, 16].map(SymbolOrdinal::new);

    let limit = integer(9);

    let facts = [
        or([is_cut.clone(), same(before.clone())]),
        or([
            Condition::operation(LogicalNot, vec![is_cut]),
            same(before.clone().slice(Some(integer(16)), None)),
        ]),
        is(LessEqual, &element(&before, first), &limit),
        is(LessEqual, &element(&before, later), &limit),
    ]
    .map(|fact| (fact, true));

    let goal = is(LessEqual, &element(&after, first), &limit);
    let mut graph = super::graph::Graph::new(types(), Arc::default());

    graph.go_to(&facts);

    assert_eq!(graph.decide(&goal), Some(true));

    // Without the later element nothing decides the goal.
    graph.go_to(&facts[..3]);

    assert_eq!(graph.decide(&goal), None);
}

#[test]
fn going_back_to_fewer_facts_forgets_the_others() {
    let mut choices = Choices(3);

    for _ in 0..500 {
        let facts = (0..5).map(|_| (choices.condition(), true)).collect::<Vec<_>>();
        let goals = [choices.condition(), choices.condition()];
        let mut used = super::graph::Graph::new(types(), Arc::default());

        for count in [1, 2, 3, 5, 4, 2, 5] {
            let mut new = super::graph::Graph::new(types(), Arc::default());

            for graph in [&mut used, &mut new] {
                graph.go_to(&facts[..count]);
            }

            for goal in &goals {
                assert_eq!(used.decide(goal), new.decide(goal), "{:?} {goal:?}", &facts[..count]);
            }
        }
    }
}

#[test]
fn facts_that_are_removed_say_nothing() {
    let mut choices = Choices(4);

    for _ in 0..200 {
        let [cache, new_cache] = [(), ()].map(|()| super::FactGroups::new(types()));

        let mut facts = super::Facts::new([]);
        let mut held = Vec::new();

        for _ in 0..12 {
            // Questions about the facts before and after others were removed.
            let kept = usize::try_from(choices.next(4)).expect("the choice is small").min(held.len());

            if let Some((_, mark)) = held.get(kept) {
                facts.undo(*mark);
                held.truncate(kept);
            }

            for _ in 0..=choices.next(3) {
                let fact = (choices.condition(), true);

                held.push((fact.clone(), facts.mark()));
                facts.add(&fact);
            }

            let new = super::Facts::new(held.iter().map(|(fact, _)| fact));

            for goal in [(); 3].map(|()| choices.condition()) {
                assert_eq!(facts.decide(&goal, &cache), new.decide(&goal, &new_cache), "{held:?} {goal:?}");
            }

            assert_eq!(facts.contradict(&cache), new.contradict(&new_cache), "{held:?}");
        }
    }
}

#[test]
fn a_run_of_operations_calculates_each_range_once() {
    const LENGTH: usize = 8;

    let cache = super::FactGroups::new(types());
    let mut facts = super::Facts::new([]);
    let mut result = value(SMALL);

    for slot in 1..=u32::try_from(LENGTH).expect("the run is short") {
        let sum = is(Add, &result, &value(SMALL + 1));

        result = value(LARGE + slot);

        assert_eq!(
            facts.decide(&is(LessEqual, &sum, &integer(4 * i64::from(slot) + 4)), &cache),
            Some(true)
        );

        facts.add(&(is(Operator::Equal, &result, &sum), true));
    }

    assert!(cache.calculated_ranges() <= 3 * LENGTH, "{}", cache.calculated_ranges());
}

#[test]
fn replacing_the_last_fact_keeps_the_ranges_of_the_others() {
    const LENGTH: usize = 8;

    let cache = super::FactGroups::new(types());
    let mut facts = super::Facts::new([]);
    let mut result = value(SMALL);

    for slot in 1..=u32::try_from(LENGTH).expect("the run is short") {
        let sum = is(Add, &result, &value(SMALL + 1));

        result = value(LARGE + slot);
        facts.add(&(is(Operator::Equal, &result, &sum), true));
    }

    let before_last = facts.mark();

    // The first question comes when all facts are there. These limits say less than the ranges do.
    for limit in 100..100 + i64::try_from(LENGTH).expect("the run is short") {
        facts.undo(before_last);
        facts.add(&(is(LessEqual, &result, &integer(limit)), true));

        assert_eq!(facts.decide(&is(LessEqual, &result, &integer(limit + 1)), &cache), Some(true));
    }

    assert!(cache.calculated_ranges() <= 2 * LENGTH, "{}", cache.calculated_ranges());
}

#[test]
fn a_run_of_sums_compares_each_pair_a_few_times() {
    const LENGTH: usize = 32;

    let cache = super::FactGroups::new(types());
    let mut facts = super::Facts::new([]);
    let mut result = value(SMALL);

    for slot in 1..=u32::try_from(LENGTH).expect("the run is short") {
        let sum = is(Add, &result, &value(SMALL));

        result = value(LARGE + slot);

        assert_eq!(
            facts.decide(&is(LessEqual, &sum, &integer(4 * i64::from(slot) + 4)), &cache),
            Some(true)
        );

        facts.add(&(is(Operator::Equal, &result, &sum), true));
    }

    assert!(cache.compared_pairs() <= 6 * LENGTH * LENGTH, "{}", cache.compared_pairs());
}

#[test]
fn a_fact_answers_a_question_about_itself() {
    let cache = super::FactGroups::new(types());
    let known = is(LessEqual, &value(LARGE), &value(LARGE + 1));
    let unclear = is(LessEqual, &value(LARGE), &Condition::new(K::Unknown));

    let facts = super::Facts::new(&[(known.clone(), false), (unclear.clone(), true)]);

    assert_eq!(facts.decide(&known, &cache), Some(false));
    assert_eq!(cache.learned_facts(), 0);

    // Two unknown values can differ, even where the conditions look the same.
    assert_eq!(facts.decide(&unclear, &cache), None);
}

#[test]
fn a_trusted_condition_holds_for_equal_values_whichever_of_them_is_the_simplest() {
    let definition = PredicateSymbolId::from_symbol_id(SymbolId::new(1));
    let predicate = PredicateInstanceData::new(definition.into(), empty_substitution(definition.into()));

    let claim = |left: &Condition, right: &Condition| {
        Condition::new(K::Trusted(Condition::predicate(predicate, vec![left.clone(), right.clone()])))
    };

    for [count, length, offset] in [
        [0, 1, 2],
        [0, 2, 1],
        [1, 0, 2],
        [1, 2, 0],
        [2, 0, 1],
        [2, 1, 0],
    ] {
        let [count, length, offset] = [count, length, offset].map(|slot| value(LARGE + slot));

        let extent = is(Subtract, &is(Add, &offset, &length), &offset);

        let facts = [
            claim(&count, &extent),
            is(Equal, &count, &length),
            is(Equal, &is(Subtract, &extent, &count), &integer(0)),
        ];

        for order in [[0, 1, 2], [2, 1, 0], [1, 0, 2]] {
            let cache = super::FactGroups::new(types());
            let facts = super::Facts::new(&order.map(|fact: usize| (facts[fact].clone(), true)));

            assert_eq!(
                facts.decide(&claim(&length, &length), &cache),
                Some(true),
                "{count:?} {length:?}"
            );
        }
    }
}

#[test]
fn a_growing_chain_of_facts_is_learned_once() {
    const LENGTH: usize = 9;

    let cache = super::FactGroups::new(types());
    let mut facts = super::Facts::new([]);

    for slot in 1..u32::try_from(LENGTH).expect("the chain is short") {
        let link = is(LessEqual, &value(LARGE + slot - 1), &value(LARGE + slot));
        let start = is(LessEqual, &value(LARGE), &value(LARGE + slot));

        assert_eq!(facts.decide(&start, &cache), None);

        facts.add(&(link, true));

        assert_eq!(facts.decide(&start, &cache), Some(true));
    }

    assert_eq!(cache.learned_facts(), LENGTH - 1);
}

#[test]
fn sums_of_equal_values_have_each_others_limits() {
    let [a, b, c, d, e, same] = [0, 1, 2, 3, 4, 5].map(|slot| value(LARGE + slot));

    let facts = [
        is(Equal, &is(Subtract, &is(Add, &a, &b), &c), &is(Add, &d, &integer(5))),
        is(Equal, &same, &d),
        is(LessEqual, &is(Add, &a, &integer(57)), &is(Add, &e, &c)),
    ];

    // Both `d + c` and `same + c` are new here, and both are less than `a + b`.
    let goal = is(
        LessEqual,
        &is(Add, &is(Add, &is(Add, &d, &c), &b), &c),
        &is(Add, &is(Add, &e, &e), &integer(4030)),
    );

    let facts = super::Facts::new(&facts.map(|fact| (fact, true)));

    assert_eq!(facts.decide(&goal, &super::FactGroups::new(types())), Some(true));
}

#[test]
fn a_range_contradicts_a_sum_that_differs_by_a_constant() {
    let [a, b, c, d, e] = [0, 1, 2, 3, 4].map(|slot| value(LARGE + slot));

    // The first fact says that `a + c` is 1, and the second one that `c` is 0. So `a` is 1.
    let facts = [
        is(Equal, &is(Add, &a, &b), &is(Add, &is(Subtract, &b, &c), &integer(1))),
        is(Equal, &value(SMALL), &is(Add, &is(Add, &is(Add, &d, &c), &e), &integer(4))),
    ];

    let goal = is(LessEqual, &value(LARGE + 5), &is(Add, &a, &integer(1022)));
    let facts = super::Facts::new(&facts.map(|fact| (fact, true)));

    assert_eq!(facts.decide(&goal, &super::FactGroups::new(types())), Some(true));
}
