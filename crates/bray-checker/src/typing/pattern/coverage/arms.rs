use std::collections::BTreeSet;
use std::sync::Arc;

use bray_base::shared_slice;
use bray_bound_tree::{
    BoundExpression, BoundExpressionId, BoundNodeOrigin, BoundPatternId, BoundPatternKind, MatchCoverageEntry,
    PatternPredicate, PatternRefutability,
};
use bray_compiler_known::RepresentationRole;
use bray_diagnostics::{
    Diagnostic, DiagnosticArg, DiagnosticKind, DiagnosticLabel, DiagnosticLabelKind, DiagnosticName,
    DiagnosticPatternCoverage, DiagnosticPatternMissingCase, DiagnosticPatternUnreachability,
    DiagnosticRelatedLocation, DiagnosticRelatedLocationKind, SeverityKind,
};
use bray_source::StableRange;
use bray_symbols::{
    ConstantTermData, ConstantValueId, ConstantValueKind, NamedTypeSymbolId, StructFieldTypeQuery, StructSymbolId,
    TypeData, TypeId, UnionPayloadFieldTypeQuery,
};
use hashbrown::HashMap;
use hashbrown::hash_map::Entry;

use super::super::check::{PatternChecker, available_dependency, effective_pattern_kind};
use super::space::{Alternative, Case, CaseSpace, Covered, MissingCase, Space};
use crate::constant::constant_values_equal;
use crate::diagnostic::{diagnostic_type, expression_span, pattern_span};
use crate::{CheckerQueryError, CheckerRequestContext, CheckerSemanticQueryProvider};

/// Collects what the patterns of one match accept.
#[derive(Default)]
struct ArmSpaces {
    /// The constants of the patterns that can equal one with another identity. Equal values share the first of their
    /// identities.
    constants: Vec<ConstantValueId>,
    /// All cases of each type that a pattern looks at.
    cases: HashMap<TypeId, Arc<[Case]>>,
    /// Whether a pattern has a value that the checker couldn't find out.
    has_unknown: bool,
}

impl<C> PatternChecker<'_, '_, C>
where
    C: CheckerRequestContext
        + CheckerSemanticQueryProvider<StructFieldTypeQuery>
        + CheckerSemanticQueryProvider<UnionPayloadFieldTypeQuery>
        + ?Sized,
{
    pub(in crate::typing::pattern) fn check_matches(&mut self) -> Result<(), CheckerQueryError<C::UpstreamError>> {
        let view = self.request.view();

        for (id, expression) in view.expressions_in(self.request.unit().root()) {
            let BoundExpression::Match(expression) = expression else {
                continue;
            };

            if self.request.is_cancelled() {
                break;
            }

            self.check_match(id, expression)?;
        }

        Ok(())
    }

    fn check_match(
        &mut self,
        expression_id: BoundExpressionId,
        expression: &bray_bound_tree::BoundMatchExpression,
    ) -> Result<(), CheckerQueryError<C::UpstreamError>> {
        let subject = self.expression_type(expression.subject());

        let mut spaces = ArmSpaces::default();
        let mut covered = Covered::default();
        let mut unreachable = Vec::new();
        let mut recovered = subject.is_recovered || expression.is_recovered();

        for (index, arm) in expression.arms().iter().copied().enumerate() {
            spaces.has_unknown = false;

            let space = self.pattern_space(arm.pattern(), &mut spaces)?;
            let guard = self.guard_truth(arm.guard())?;

            let covering = covered.covering(&space);
            let is_unreachable = guard == GuardTruth::False || covering.is_some();

            if is_unreachable {
                let index = u32::try_from(index).unwrap_or(u32::MAX);

                unreachable.push(index);

                self.report_unreachable(
                    arm.pattern(),
                    DiagnosticKind::CheckingUnreachableMatchArm,
                    if guard == GuardTruth::False {
                        DiagnosticPatternUnreachability::GuardAlwaysFalse
                    } else {
                        DiagnosticPatternUnreachability::CoveredByEarlierPattern
                    },
                    covering.as_ref(),
                )?;
            }

            if guard == GuardTruth::True && !is_unreachable {
                covered.add(arm.pattern(), &space);
            }

            recovered |= self.patterns.get(&arm.pattern()).is_none_or(|pattern| pattern.is_recovered());

            recovered |= spaces.has_unknown && guard != GuardTruth::False;
        }

        let exhaustive = covered.covering(&Space::Every).is_some();

        if !exhaustive && !recovered && !matches!(self.matched_type(subject.ty), TypeData::Error) {
            let span = expression_span(self.request, expression_id);

            let (missing, omitted_count) = self.missing_cases(&covered, subject.ty)?;

            let coverage = DiagnosticPatternCoverage::new(
                diagnostic_type(self.request.context(), subject.ty)?,
                missing,
                omitted_count,
            );

            self.diagnostics.push(
                Diagnostic::new(DiagnosticKind::CheckingNonExhaustiveMatch, SeverityKind::Error)
                    .with_primary_span(span)
                    .with_label(DiagnosticLabel::primary(DiagnosticLabelKind::MatchCoverage, span))
                    .with_arg(DiagnosticArg::pattern_coverage(coverage)),
            );
        }

        self.matches
            .push(MatchCoverageEntry::new(expression_id, unreachable, exhaustive, recovered));

        Ok(())
    }

    /// Returns what a pattern accepts, and reports the alternatives in it that can never match.
    fn pattern_space(
        &mut self,
        id: BoundPatternId,
        spaces: &mut ArmSpaces,
    ) -> Result<Space, CheckerQueryError<C::UpstreamError>> {
        let Some(pattern) = self.request.view().pattern(id) else {
            panic!("bound node {:?} must belong to the committed tree and checked inputs", id);
        };

        let Some(checked) = self.patterns.get(&id).copied() else {
            return Ok(Space::None);
        };

        match checked.refutability() {
            PatternRefutability::Recovered => return Ok(Space::None),
            PatternRefutability::Irrefutable => return Ok(Space::Every),
            PatternRefutability::Refutable => {}
        }

        match effective_pattern_kind(pattern, checked.target()) {
            BoundPatternKind::Alternative => return self.alternatives_space(pattern.children(), spaces),
            BoundPatternKind::Grouped => {
                let [grouped] = pattern.children() else {
                    panic!("grouped pattern {id:?} must contain one pattern");
                };

                return self.pattern_space(*grouped, spaces);
            }
            _ => {}
        }

        let case = match checked.test() {
            Some(PatternPredicate::Literal(literal)) => self.constant_case(literal.value(), spaces),
            Some(PatternPredicate::Constant(_)) | None => {
                let Some(value) = self.constant_value(id, spaces) else {
                    return Ok(Space::None);
                };

                self.constant_case(value, spaces)
            }
            Some(PatternPredicate::NullableAbsent) => Case::NullableAbsent,
            Some(PatternPredicate::NullablePresent) => Case::NullablePresent,
            Some(PatternPredicate::ActiveUnionVariant(variant)) => Case::UnionVariant(variant),
            Some(
                PatternPredicate::ProductShape(_)
                | PatternPredicate::TupleShape(_)
                | PatternPredicate::ArrayShape(_)
                | PatternPredicate::OwnedTarget,
            ) => Case::Whole,
        };

        let mut parts = Vec::new();

        for child in pattern.children() {
            let projection = self.patterns.get(child).and_then(|child| child.projection());

            let Some(projection) = projection else {
                panic!("checked pattern {child:?} must know which part of its subject it tests");
            };

            parts.push((projection, self.pattern_space(*child, spaces)?));
        }

        let cases = match spaces.cases.entry(checked.input_type()) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => entry.insert(self.cases(checked.input_type())?),
        };

        // The list is shared, so this copies only a reference.
        Ok(Space::Case(CaseSpace { case, cases: cases.clone(), parts }))
    }

    fn alternatives_space(
        &mut self,
        patterns: &[BoundPatternId],
        spaces: &mut ArmSpaces,
    ) -> Result<Space, CheckerQueryError<C::UpstreamError>> {
        let mut alternatives = Vec::with_capacity(patterns.len());
        let mut covered = Covered::default();

        for pattern in patterns.iter().copied() {
            let space = self.pattern_space(pattern, spaces)?;

            if let Some(covering) = covered.covering(&space) {
                self.report_unreachable(
                    pattern,
                    DiagnosticKind::CheckingUnreachablePatternAlternative,
                    DiagnosticPatternUnreachability::CoveredByEarlierPattern,
                    Some(&covering),
                )?;
            } else {
                covered.add(pattern, &space);
                alternatives.push(Alternative { pattern, space });
            }
        }

        Ok(Space::OneOf(alternatives))
    }

    /// Returns the type that a pattern looks at, which is behind a borrow if there is one.
    fn matched_type(&self, ty: TypeId) -> &TypeData {
        let values = self.request.semantic_values();

        values.type_data(values.unborrowed_type(ty))
    }

    /// Returns all cases of a type, or nothing if they can't be listed.
    fn cases(&self, ty: TypeId) -> Result<Arc<[Case]>, CheckerQueryError<C::UpstreamError>> {
        let cases = match self.matched_type(ty) {
            TypeData::Nullable(_) => shared_slice([Case::NullableAbsent, Case::NullablePresent]),
            TypeData::Named { definition: NamedTypeSymbolId::Union(union), .. } => {
                let union = available_dependency(self.request.union(*union))?.flatten();

                shared_slice(
                    union
                        .iter()
                        .flat_map(|union| union.variants().iter().copied().map(Case::UnionVariant)),
                )
            }
            TypeData::Named {
                definition: NamedTypeSymbolId::Struct(structure), ..
            } => {
                let boolean = self
                    .request
                    .available_compiler_known_symbols()
                    .representation_symbol::<StructSymbolId>(RepresentationRole::ScalarBool);

                if boolean == Some(*structure) {
                    shared_slice([Case::Boolean(false), Case::Boolean(true)])
                } else {
                    shared_slice([Case::Whole])
                }
            }
            TypeData::Tuple(_) | TypeData::Array { .. } | TypeData::OwnedIndirection { .. } => {
                shared_slice([Case::Whole])
            }
            _ => shared_slice([]),
        };

        Ok(cases)
    }

    fn missing_cases(
        &self,
        covered: &Covered,
        subject: TypeId,
    ) -> Result<(Vec<DiagnosticPatternMissingCase>, u64), CheckerQueryError<C::UpstreamError>> {
        /// A match can miss thousands of cases. This many show what is missing, and the message counts the others.
        const MAX_REPORTED_CASES: usize = 8;

        let mut missing = self.describe_missing(&covered.missing_cases(&self.cases(subject)?));

        if missing.is_empty() {
            missing.push(DiagnosticPatternMissingCase::RemainingValues);
        }

        let omitted = missing.len().saturating_sub(MAX_REPORTED_CASES);

        missing.truncate(MAX_REPORTED_CASES);

        Ok((missing, u64::try_from(omitted).unwrap_or(u64::MAX)))
    }

    fn describe_missing(&self, missing: &[MissingCase]) -> Vec<DiagnosticPatternMissingCase> {
        let mut described = Vec::new();

        for missing in missing {
            let case = match missing.case {
                Case::Boolean(value) => DiagnosticPatternMissingCase::Boolean(value),
                Case::NullableAbsent => DiagnosticPatternMissingCase::NullableAbsent,
                Case::NullablePresent => DiagnosticPatternMissingCase::NullablePresent,
                Case::UnionVariant(variant) => {
                    let Some(name) = self.request.symbols().member_name(variant.into()) else {
                        panic!("checked union variant {variant:?} must have a source member name");
                    };

                    DiagnosticPatternMissingCase::UnionVariant(DiagnosticName::of(&name))
                }
                Case::Constant(_) | Case::Whole => continue,
            };

            let inside = self.describe_missing(&missing.inside);

            if inside.is_empty() {
                described.push(case);
            } else {
                described.extend(inside.into_iter().map(|inside| DiagnosticPatternMissingCase::Inside {
                    // Each missing case inside is reported with the case around it.
                    case: Box::new(case.clone()),
                    missing: Box::new(inside),
                }));
            }
        }

        described
    }

    fn report_unreachable(
        &mut self,
        pattern: BoundPatternId,
        kind: DiagnosticKind,
        reason: DiagnosticPatternUnreachability,
        covering: Option<&BTreeSet<BoundPatternId>>,
    ) -> Result<(), CheckerQueryError<C::UpstreamError>> {
        let span = pattern_span(self.request, pattern);

        let mut diagnostic = Diagnostic::new(kind, SeverityKind::Warning)
            .with_primary_span(span)
            .with_label(DiagnosticLabel::primary(DiagnosticLabelKind::PatternFailure, span))
            .with_arg(DiagnosticArg::pattern_unreachability(reason));

        for covering in covering.into_iter().flatten().copied() {
            let related = pattern_span(self.request, covering);

            if related != span {
                diagnostic = diagnostic.with_related_location(DiagnosticRelatedLocation::new(
                    DiagnosticRelatedLocationKind::CoveredByPattern,
                    related,
                ));
            }
        }

        self.diagnostics.push(diagnostic);

        Ok(())
    }

    fn constant_case(&self, value: ConstantValueId, spaces: &mut ArmSpaces) -> Case {
        let values = self.request.semantic_values();

        match values.constant_value_data(value).kind() {
            ConstantValueKind::Boolean(value) => return Case::Boolean(*value),
            // Two of these values are only equal when they have the same identity.
            ConstantValueKind::Character(_) | ConstantValueKind::Integer(_) | ConstantValueKind::String(_) => {
                return Case::Constant(value);
            }
            _ => {}
        }

        let equal = spaces
            .constants
            .iter()
            .copied()
            .find(|constant| constant_values_equal(values, *constant, value));

        Case::Constant(equal.unwrap_or_else(|| {
            spaces.constants.push(value);

            value
        }))
    }

    /// Returns the value of a pattern that names a constant, if it is known.
    fn constant_value(&self, pattern: BoundPatternId, spaces: &mut ArmSpaces) -> Option<ConstantValueId> {
        let Some(evidence) = self.constant_patterns.get(&pattern) else {
            spaces.has_unknown = true;

            return None;
        };

        // A constant that depends on a generic argument can have any value, so no value is certain to be covered.
        let ConstantTermData::Value(value) = self.request.semantic_values().constant_term_data(evidence.term()) else {
            return None;
        };

        let data = self.request.semantic_values().constant_value_data(*value);

        if matches!(data.kind(), ConstantValueKind::Error) {
            spaces.has_unknown = true;

            return None;
        }

        Some(*value)
    }

    fn guard_truth(&self, guard: Option<BoundExpressionId>) -> Result<GuardTruth, CheckerQueryError<C::UpstreamError>> {
        let Some(guard) = guard else {
            return Ok(GuardTruth::True);
        };

        if let Some(value) = self.constant_guards.get(&guard) {
            let value = self.request.semantic_values().constant_value_data(*value);

            return Ok(match value.kind() {
                ConstantValueKind::Boolean(true) => GuardTruth::True,
                ConstantValueKind::Boolean(false) => GuardTruth::False,
                _ => GuardTruth::Unknown,
            });
        }

        let Some(BoundExpression::Literal(literal)) = self.request.view().expression(guard) else {
            return Ok(GuardTruth::Unknown);
        };

        if literal.kind() != bray_bound_tree::BoundLiteralKind::Boolean {
            return Ok(GuardTruth::Unknown);
        }

        Ok(match self.boolean_literal_value(literal.origin(), literal.spelling_range())? {
            Some(true) => GuardTruth::True,
            Some(false) => GuardTruth::False,
            None => GuardTruth::Unknown,
        })
    }

    fn boolean_literal_value(
        &self,
        origin: BoundNodeOrigin,
        range: StableRange,
    ) -> Result<Option<bool>, CheckerQueryError<C::UpstreamError>> {
        let source = self.request.source(origin.source_anchor());

        Ok(match source.text_for_range(range) {
            Some("true") => Some(true),
            Some("false") => Some(false),
            Some(_) | None => None,
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum GuardTruth {
    False,
    True,
    Unknown,
}
