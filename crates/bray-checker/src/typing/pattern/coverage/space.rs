use std::collections::BTreeSet;
use std::sync::Arc;

use bray_bound_tree::{BoundPatternId, PatternProjection};
use bray_symbols::{ConstantValueId, UnionVariantSymbolId};
use hashbrown::HashMap;

/// One of the cases that the values of a type fall into.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(super) enum Case {
    Boolean(bool),
    /// One value of a type with too many values to list them.
    Constant(ConstantValueId),
    NullableAbsent,
    NullablePresent,
    UnionVariant(UnionVariantSymbolId),
    /// The only case of a type whose values all have the same parts, such as a tuple.
    Whole,
}

/// The values that a pattern accepts for certain.
#[derive(Clone, Debug)]
pub(super) enum Space {
    Every,
    None,
    Case(CaseSpace),
    /// The values of several alternatives.
    OneOf(Vec<Alternative>),
}

/// The values of one case with parts that are in the given spaces. A part without a space can have every value.
#[derive(Clone, Debug)]
pub(super) struct CaseSpace {
    pub(super) case: Case,
    /// All cases of the type, or nothing if they can't be listed.
    pub(super) cases: Arc<[Case]>,
    pub(super) parts: Vec<(PatternProjection, Space)>,
}

/// The values that one pattern accepts, with the pattern to name when it covers a later one.
#[derive(Clone, Debug)]
pub(super) struct Alternative {
    pub(super) pattern: BoundPatternId,
    pub(super) space: Space,
}

/// A case that no pattern accepts, or only for some values of its parts.
#[derive(Debug, Eq, PartialEq)]
pub(super) struct MissingCase {
    pub(super) case: Case,
    /// What is missing in the only part that the patterns look at.
    pub(super) inside: Vec<MissingCase>,
}

/// What several patterns accept together. A match can have a pattern for each of thousands of variants, so each case only
/// leads to the patterns that look at it.
#[derive(Debug, Default)]
pub(super) struct Covered {
    /// The first pattern that accepts every value.
    everything: Option<BoundPatternId>,
    cases: HashMap<Case, Vec<Alternative>>,
    /// All cases of the type, or nothing if they can't be listed or no pattern looks at a case.
    listed: Arc<[Case]>,
}

impl Covered {
    pub(super) fn add(&mut self, pattern: BoundPatternId, space: &Space) {
        match space {
            Space::None => {}
            Space::Every => {
                self.everything.get_or_insert(pattern);
            }
            Space::OneOf(alternatives) => {
                for alternative in alternatives {
                    self.add(alternative.pattern, &alternative.space);
                }
            }
            Space::Case(case) => {
                if self.listed.is_empty() {
                    // The list is shared, so this copies only a reference.
                    self.listed = case.cases.clone();
                }

                // The space of an alternative also stays in the space of the pattern around it.
                self.cases
                    .entry(case.case)
                    .or_default()
                    .push(Alternative { pattern, space: space.clone() });
            }
        }
    }

    /// Returns the patterns that together accept every value of `space`, or `None` if a value is left.
    pub(super) fn covering(&self, space: &Space) -> Option<BTreeSet<BoundPatternId>> {
        if let Some(pattern) = self.everything {
            return Some(BTreeSet::from([pattern]));
        }

        match space {
            Space::None => None,
            Space::Every if self.listed.is_empty() => None,
            Space::Every => covering_all(self.listed.iter(), |case| covering_case(&self.rows(*case), *case, &[], &[])),
            Space::Case(wanted) => covering_case(&self.rows(wanted.case), wanted.case, &wanted.parts, &[]),
            Space::OneOf(alternatives) => covering_all(alternatives, |alternative| self.covering(&alternative.space)),
        }
    }

    /// Returns the cases of a type that the patterns leave open.
    pub(super) fn missing_cases(&self, cases: &[Case]) -> Vec<MissingCase> {
        missing_among(cases, |case| self.rows(case))
    }

    fn rows(&self, case: Case) -> Vec<Row<'_>> {
        self.cases
            .get(&case)
            .into_iter()
            .flatten()
            .map(|pattern| Row {
                pattern: pattern.pattern,
                parts: vec![&pattern.space],
            })
            .collect()
    }
}

/// What one pattern demands of several parts of a value. The last part is compared first.
#[derive(Clone)]
struct Row<'space> {
    pattern: BoundPatternId,
    parts: Vec<&'space Space>,
}

impl<'space> Row<'space> {
    fn accepts_everything(&self) -> bool {
        self.parts.iter().all(|part| matches!(part, Space::Every))
    }

    /// Adds one row for each alternative of the last part to `rows`.
    fn split_alternatives(self, rows: &mut Vec<Self>) {
        let Some(Space::OneOf(alternatives)) = self.parts.last() else {
            rows.push(self);

            return;
        };

        for alternative in alternatives {
            let mut parts = self.parts.clone();

            parts.pop();
            parts.push(&alternative.space);

            Self { pattern: alternative.pattern, parts }.split_alternatives(rows);
        }
    }
}

/// Rows without alternatives in their last part, by the case that this part looks at.
struct RowsByCase<'space> {
    rows: Vec<Row<'space>>,
    cases: HashMap<Case, Vec<usize>>,
    /// The rows that accept every value of the last part.
    every: Vec<usize>,
}

impl<'space> RowsByCase<'space> {
    fn new(rows: &[Row<'space>]) -> Self {
        let rows = split_rows(rows);
        let mut cases = HashMap::<_, Vec<_>>::new();
        let mut every = Vec::new();

        for (index, row) in rows.iter().enumerate() {
            match row.parts.last() {
                Some(Space::Case(space)) => cases.entry(space.case).or_default().push(index),
                Some(Space::Every) => every.push(index),
                Some(Space::None | Space::OneOf(_)) | None => {}
            }
        }

        Self { rows, cases, every }
    }

    /// Returns the rows that accept values of a case, in the order of the patterns.
    fn of(&self, case: Case) -> Vec<Row<'space>> {
        let mut indexes = self
            .cases
            .get(&case)
            .into_iter()
            .flatten()
            .chain(&self.every)
            .collect::<Vec<_>>();

        indexes.sort_unstable();

        // The parts are borrowed, so this copies only short lists of references.
        indexes.into_iter().map(|index| self.rows[*index].clone()).collect()
    }
}

fn covering_rows(rows: &[Row<'_>], wanted: &[&Space]) -> Option<BTreeSet<BoundPatternId>> {
    if let Some(row) = rows.iter().find(|row| row.accepts_everything()) {
        return Some(BTreeSet::from([row.pattern]));
    }

    let (last, others) = wanted.split_last()?;

    match last {
        Space::None => None,
        Space::OneOf(alternatives) => covering_all(alternatives, |alternative| {
            let mut wanted = others.to_vec();

            wanted.push(&alternative.space);

            covering_rows(rows, &wanted)
        }),
        Space::Case(wanted) => {
            let rows = split_rows(rows);

            covering_case(&rows, wanted.case, &wanted.parts, others)
        }
        Space::Every => {
            let rows = RowsByCase::new(rows);

            match listed_cases(&rows.rows) {
                Some(cases) => covering_all(cases.iter(), |case| covering_case(&rows.of(*case), *case, &[], others)),
                None => {
                    let rows = rows
                        .rows
                        .into_iter()
                        .filter_map(|mut row| matches!(row.parts.pop(), Some(Space::Every)).then_some(row))
                        .collect::<Vec<_>>();

                    covering_rows(&rows, others)
                }
            }
        }
    }
}

/// Returns all cases of the type of the last part, if a row looks at a case of it and they can be listed.
fn listed_cases<'space>(rows: &[Row<'space>]) -> Option<&'space Arc<[Case]>> {
    rows.iter().find_map(|row| match row.parts.last() {
        Some(Space::Case(space)) if !space.cases.is_empty() => Some(&space.cases),
        _ => None,
    })
}

/// Returns the patterns that cover all of `items`, or `None` if one of them isn't covered.
fn covering_all<T>(
    items: impl IntoIterator<Item = T>,
    covering: impl Fn(T) -> Option<BTreeSet<BoundPatternId>>,
) -> Option<BTreeSet<BoundPatternId>> {
    let mut patterns = BTreeSet::new();

    for item in items {
        patterns.append(&mut covering(item)?);
    }

    Some(patterns)
}

fn covering_case(
    rows: &[Row<'_>],
    case: Case,
    wanted: &[(PatternProjection, Space)],
    others: &[&Space],
) -> Option<BTreeSet<BoundPatternId>> {
    let projections = tested_parts(rows, case, wanted);
    let rows = rows_of_case(rows, case, &projections);
    let mut parts = others.to_vec();

    parts.extend(projections.iter().map(|projection| part(wanted, *projection)));

    covering_rows(&rows, &parts)
}

fn split_rows<'space>(rows: &[Row<'space>]) -> Vec<Row<'space>> {
    let mut split = Vec::with_capacity(rows.len());

    for row in rows {
        // The parts are borrowed, so this copies only a short list of references.
        row.clone().split_alternatives(&mut split);
    }

    split
}

/// Returns the parts of a case that the rows or the wanted values look at.
fn tested_parts(rows: &[Row<'_>], case: Case, wanted: &[(PatternProjection, Space)]) -> Vec<PatternProjection> {
    let mut projections = Vec::new();

    let tested = rows.iter().filter_map(|row| match row.parts.last() {
        Some(Space::Case(space)) if space.case == case => Some(space.parts.as_slice()),
        _ => None,
    });

    for (projection, _) in tested.chain([wanted]).flatten() {
        if !projections.contains(projection) {
            projections.push(*projection);
        }
    }

    projections
}

/// Replaces the last part of each row that accepts values of `case` with the parts of that case.
fn rows_of_case<'space>(rows: &[Row<'space>], case: Case, projections: &[PatternProjection]) -> Vec<Row<'space>> {
    rows.iter()
        .filter_map(|row| {
            let (last, others) = row.parts.split_last()?;

            let tested = match last {
                Space::Every => &[],
                Space::Case(space) if space.case == case => space.parts.as_slice(),
                Space::Case(_) | Space::None | Space::OneOf(_) => return None,
            };

            let mut parts = others.to_vec();

            parts.extend(projections.iter().map(|projection| part(tested, *projection)));

            Some(Row { pattern: row.pattern, parts })
        })
        .collect()
}

fn part(parts: &[(PatternProjection, Space)], projection: PatternProjection) -> &Space {
    parts
        .iter()
        .find_map(|(candidate, space)| (*candidate == projection).then_some(space))
        .unwrap_or(&Space::Every)
}

/// Returns the cases that patterns with a single part leave open. `rows` gives the rows that look at a case.
fn missing_among<'space>(cases: &[Case], rows: impl Fn(Case) -> Vec<Row<'space>>) -> Vec<MissingCase> {
    cases
        .iter()
        .filter_map(|case| {
            let rows = rows(*case);

            covering_case(&rows, *case, &[], &[])
                .is_none()
                .then(|| MissingCase { case: *case, inside: missing_inside(&rows, *case) })
        })
        .collect()
}

fn missing_inside(rows: &[Row<'_>], case: Case) -> Vec<MissingCase> {
    let projections = tested_parts(rows, case, &[]);

    // With several parts, a missing value is a combination of them, which would be hard to read.
    let [_] = projections.as_slice() else {
        return Vec::new();
    };

    let rows = RowsByCase::new(&rows_of_case(rows, case, &projections));

    listed_cases(&rows.rows).map_or_else(Vec::new, |cases| missing_among(cases, |case| rows.of(case)))
}
