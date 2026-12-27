use std::collections::BTreeSet;
use std::sync::Arc;

use bray_bound_tree::{BoundPatternId, PatternProjection};
use bray_symbols::{ConstantValueId, UnionVariantSymbolId};

/// One of the cases that the values of a type fall into.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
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

/// Returns the patterns that together accept every value of `space`, or `None` if a value is left.
pub(super) fn covering_patterns(patterns: &[Alternative], space: &Space) -> Option<BTreeSet<BoundPatternId>> {
    covering_rows(&rows(patterns), &[space])
}

/// Returns the cases of a type that `patterns` leave open.
pub(super) fn missing_cases(patterns: &[Alternative], cases: &[Case]) -> Vec<MissingCase> {
    missing_in_column(&rows(patterns), cases)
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

fn rows(patterns: &[Alternative]) -> Vec<Row<'_>> {
    patterns
        .iter()
        .map(|pattern| Row {
            pattern: pattern.pattern,
            parts: vec![&pattern.space],
        })
        .collect()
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
            let rows = split_rows(rows);

            let cases = rows.iter().find_map(|row| match row.parts.last() {
                Some(Space::Case(space)) if !space.cases.is_empty() => Some(&space.cases),
                _ => None,
            });

            match cases {
                Some(cases) => covering_all(cases.iter(), |case| covering_case(&rows, *case, &[], others)),
                None => {
                    let rows = rows
                        .into_iter()
                        .filter_map(|mut row| matches!(row.parts.pop(), Some(Space::Every)).then_some(row))
                        .collect::<Vec<_>>();

                    covering_rows(&rows, others)
                }
            }
        }
    }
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

/// Returns the cases that rows with a single part leave open.
fn missing_in_column(rows: &[Row<'_>], cases: &[Case]) -> Vec<MissingCase> {
    let rows = split_rows(rows);

    cases
        .iter()
        .copied()
        .filter(|case| covering_case(&rows, *case, &[], &[]).is_none())
        .map(|case| MissingCase { case, inside: missing_inside(&rows, case) })
        .collect()
}

fn missing_inside(rows: &[Row<'_>], case: Case) -> Vec<MissingCase> {
    let projections = tested_parts(rows, case, &[]);

    // With several parts, a missing value is a combination of them, which would be hard to read.
    let [_] = projections.as_slice() else {
        return Vec::new();
    };

    let rows = split_rows(&rows_of_case(rows, case, &projections));

    let cases = rows.iter().find_map(|row| match row.parts.last() {
        // The list is shared, so this copies only a reference.
        Some(Space::Case(space)) => Some(space.cases.clone()),
        _ => None,
    });

    cases.map_or_else(Vec::new, |cases| missing_in_column(&rows, &cases))
}
