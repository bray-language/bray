use bray_bound_tree::{
    BoundAssignmentOperator, BoundExpression, BoundExpressionId, BoundMemberSelector, BoundOperator,
    BoundReferenceTarget, BoundStructuredExpressionKind, BoundUnitView, BoundUnresolvedReferenceKind,
    IterationSourceMode,
};
use bray_symbols::MemberLookupResult;
use bray_syntax::{IterationSourceSyntax, SyntaxKind, SyntaxToken};

use crate::binding::name::symbol_name;
use crate::lookup::ResolvedName;

/// Returns how an iteration takes its source. Without a marker, it borrows storage that the source names, and consumes
/// any other value.
pub(super) fn iteration_source_mode(
    unit: BoundUnitView<'_>,
    syntax: &IterationSourceSyntax,
    source: BoundExpressionId,
) -> IterationSourceMode {
    match syntax.mode_token().map(|token| token.kind()) {
        Some(SyntaxKind::MutKeyword) => IterationSourceMode::Mutable,
        Some(SyntaxKind::MoveKeyword) => IterationSourceMode::Move,
        _ if names_storage(unit, source) => IterationSourceMode::Shared,
        _ => IterationSourceMode::Move,
    }
}

/// Whether `expression` is an access path. An expression with an error counts as one.
pub(super) fn names_storage(unit: BoundUnitView<'_>, expression: BoundExpressionId) -> bool {
    match unit.expression(expression) {
        Some(BoundExpression::Structured(expression)) => match expression.kind() {
            BoundStructuredExpressionKind::ElementIndex | BoundStructuredExpressionKind::SliceIndex => true,
            BoundStructuredExpressionKind::TrustBoundary => expression
                .operands()
                .first()
                .is_none_or(|operand| names_storage(unit, *operand)),
            _ => false,
        },
        Some(
            BoundExpression::Name(_)
            | BoundExpression::PatternReference(_)
            | BoundExpression::MemberAccess(_)
            | BoundExpression::TraitQualifiedMember(_)
            | BoundExpression::UnresolvedReference(_)
            | BoundExpression::Error(_),
        )
        | None => true,
        Some(_) => false,
    }
}

pub(super) fn classify_operator(kind: SyntaxKind) -> Option<BoundOperator> {
    Some(match kind {
        SyntaxKind::PipePipeToken => BoundOperator::LogicalOr,
        SyntaxKind::AmpersandAmpersandToken => BoundOperator::LogicalAnd,
        SyntaxKind::EqualsEqualsToken => BoundOperator::Equal,
        SyntaxKind::BangEqualsToken => BoundOperator::NotEqual,
        SyntaxKind::LessToken => BoundOperator::Less,
        SyntaxKind::LessEqualsToken => BoundOperator::LessEqual,
        SyntaxKind::GreaterToken => BoundOperator::Greater,
        SyntaxKind::GreaterEqualsToken => BoundOperator::GreaterEqual,
        SyntaxKind::PipeToken => BoundOperator::BitwiseOr,
        SyntaxKind::CaretToken => BoundOperator::BitwiseXor,
        SyntaxKind::AmpersandToken => BoundOperator::BitwiseAnd,
        SyntaxKind::LessLessToken => BoundOperator::ShiftLeft,
        SyntaxKind::GreaterGreaterToken => BoundOperator::ShiftRight,
        SyntaxKind::PlusToken => BoundOperator::Add,
        SyntaxKind::MinusToken => BoundOperator::Subtract,
        SyntaxKind::StarToken => BoundOperator::Multiply,
        SyntaxKind::SlashToken => BoundOperator::Divide,
        SyntaxKind::PercentToken => BoundOperator::Remainder,
        SyntaxKind::AtToken => BoundOperator::MatrixMultiply,
        SyntaxKind::StarStarToken => BoundOperator::Exponentiate,
        SyntaxKind::TildeToken => BoundOperator::BitwiseNot,
        SyntaxKind::BangToken => BoundOperator::LogicalNot,
        _ => return None,
    })
}

pub(super) fn classify_assignment_operator(kind: SyntaxKind) -> Option<BoundAssignmentOperator> {
    Some(match kind {
        SyntaxKind::EqualsToken => BoundAssignmentOperator::Assign,
        SyntaxKind::PlusEqualsToken => BoundAssignmentOperator::Add,
        SyntaxKind::MinusEqualsToken => BoundAssignmentOperator::Subtract,
        SyntaxKind::StarEqualsToken => BoundAssignmentOperator::Multiply,
        SyntaxKind::SlashEqualsToken => BoundAssignmentOperator::Divide,
        SyntaxKind::PercentEqualsToken => BoundAssignmentOperator::Remainder,
        SyntaxKind::AtEqualsToken => BoundAssignmentOperator::MatrixMultiply,
        SyntaxKind::AmpersandEqualsToken => BoundAssignmentOperator::BitwiseAnd,
        SyntaxKind::PipeEqualsToken => BoundAssignmentOperator::BitwiseOr,
        SyntaxKind::CaretEqualsToken => BoundAssignmentOperator::BitwiseXor,
        SyntaxKind::LessLessEqualsToken => BoundAssignmentOperator::ShiftLeft,
        SyntaxKind::GreaterGreaterEqualsToken => BoundAssignmentOperator::ShiftRight,
        SyntaxKind::StarStarEqualsToken => BoundAssignmentOperator::Exponentiate,
        _ => return None,
    })
}

pub(super) fn structured_kind(kind: SyntaxKind) -> Option<BoundStructuredExpressionKind> {
    Some(match kind {
        SyntaxKind::UnitExpression => BoundStructuredExpressionKind::Unit,
        SyntaxKind::AbsenceExpression => BoundStructuredExpressionKind::Absence,
        SyntaxKind::TupleExpression => BoundStructuredExpressionKind::Tuple,
        SyntaxKind::ConditionalExpression => BoundStructuredExpressionKind::Conditional,
        SyntaxKind::WhileExpression => BoundStructuredExpressionKind::While,
        SyntaxKind::LoopExpression => BoundStructuredExpressionKind::Loop,
        SyntaxKind::WithExpression => BoundStructuredExpressionKind::With,
        SyntaxKind::BorrowExpression => BoundStructuredExpressionKind::Borrow,
        SyntaxKind::TrustBoundaryExpression => BoundStructuredExpressionKind::TrustBoundary,
        SyntaxKind::AssertionExpression => BoundStructuredExpressionKind::Assertion,
        SyntaxKind::ResultPropagationExpression => BoundStructuredExpressionKind::ResultPropagation,
        SyntaxKind::CatchExpression => BoundStructuredExpressionKind::Catch,
        SyntaxKind::PanicExpression => BoundStructuredExpressionKind::Panic,
        _ => return None,
    })
}

pub(super) fn member_selector(operation: &bray_syntax::MemberAccessOperationSyntax) -> Option<BoundMemberSelector> {
    if let Some(token) = operation.identifier_token() {
        return symbol_name(&token).map(BoundMemberSelector::Name);
    }

    let token = operation.tuple_element_index_token().filter(|token| !token.is_missing())?;

    Some(BoundMemberSelector::TupleElement(tuple_element_index(&token)))
}

/// Returns the position that a tuple element index names.
pub(in crate::binding) fn tuple_element_index(token: &SyntaxToken) -> u32 {
    // No tuple has so many elements that a position doesn't fit, so the largest one is outside of every tuple too.
    token.text().trim_start_matches('.').parse().unwrap_or(u32::MAX)
}

pub(super) fn reference_target(target: ResolvedName) -> BoundReferenceTarget {
    match target {
        ResolvedName::Local(id) => BoundReferenceTarget::Local(id),
        ResolvedName::Surface(id) => BoundReferenceTarget::Surface(id),
    }
}

pub(super) enum ReferenceResolution {
    Resolved(BoundReferenceTarget),
    Unresolved(BoundUnresolvedReferenceKind, Vec<BoundReferenceTarget>),
}

pub(super) fn classify_reference_result(result: MemberLookupResult<ResolvedName>) -> ReferenceResolution {
    let result = result.map(reference_target, reference_target);

    match result {
        MemberLookupResult::Found(target) => ReferenceResolution::Resolved(target),
        MemberLookupResult::NotFound => {
            ReferenceResolution::Unresolved(BoundUnresolvedReferenceKind::NotFound, Vec::new())
        }
        MemberLookupResult::UndeclaredDependency => {
            ReferenceResolution::Unresolved(BoundUnresolvedReferenceKind::UndeclaredDependency, Vec::new())
        }
        MemberLookupResult::WrongKind(candidates) => {
            ReferenceResolution::Unresolved(BoundUnresolvedReferenceKind::WrongKind, candidates.into_vec())
        }
        MemberLookupResult::Ambiguous(candidates) => {
            ReferenceResolution::Unresolved(BoundUnresolvedReferenceKind::Ambiguous, candidates.into_vec())
        }
        MemberLookupResult::Inaccessible(candidates) => {
            ReferenceResolution::Unresolved(BoundUnresolvedReferenceKind::Inaccessible, candidates.into_vec())
        }
        MemberLookupResult::Malformed(candidates) => {
            ReferenceResolution::Unresolved(BoundUnresolvedReferenceKind::Malformed, candidates.into_vec())
        }
    }
}
