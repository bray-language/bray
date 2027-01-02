//! Parentheses around expressions that a program means the same without.

use bray_source::TextRange;
use bray_syntax::{
    ExpressionSyntax, GroupedExpressionSyntax, PrimaryExpressionSyntax, SourceUnitSyntax, SyntaxKind, SyntaxNodeView,
    SyntaxWalkControl, SyntaxWalkEvent, walk_direct_child_nodes, walk_source_unit,
};

use crate::parser::{GENERIC_ARGUMENT_LIST_FOLLOWERS, binding_strength, is_assignment_operator};

/// Two parentheses around an expression that means the same without them.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct UnnecessaryParentheses {
    opening: TextRange,
    closing: TextRange,
    use_of: ParenthesesUse,
}

/// What unnecessary parentheses still do for a reader.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum ParenthesesUse {
    /// Nothing. They stand around a whole expression or around a single value.
    Nothing,
    /// They show which operator applies first, as in `(a && b) || c`.
    ShowsOrder,
}

impl UnnecessaryParentheses {
    /// Returns the range from the opening to the closing parenthesis.
    pub fn range(&self) -> TextRange {
        self.opening.cover(self.closing)
    }

    /// Returns what the parentheses do for a reader.
    pub const fn use_of(&self) -> ParenthesesUse {
        self.use_of
    }

    /// Returns what stands in place of the two parentheses when only they go from `text`, the text of their source.
    pub fn edits(&self, text: &str) -> [(TextRange, &'static str); 2] {
        [self.opening, self.closing].map(|parenthesis| {
            let before = &text[..parenthesis.start().bytes() as usize];
            let after = &text[parenthesis.end().bytes() as usize..];

            (parenthesis, separator(before, after))
        })
    }
}

/// Finds the parentheses in a source that its expressions don't need, in the order of their opening parentheses.
///
/// All of them can go together. Parentheses that the program needs are left out, and so are some that only a wider look
/// at the source could prove unnecessary.
pub fn unnecessary_parentheses(source_unit: &SourceUnitSyntax) -> Vec<UnnecessaryParentheses> {
    let mut finder = Finder {
        around: Vec::new(),
        statements: vec![Statement::default()],
        braces: 0,
        ranges: 0,
        ends_with_arguments: false,
        found: Vec::new(),
    };

    walk_source_unit(source_unit, |event| {
        match event {
            SyntaxWalkEvent::EnterNode(node) => finder.enter(node),
            SyntaxWalkEvent::Token(token) => finder.pass(token.kind()),
            SyntaxWalkEvent::ExitNode(_) => finder.leave(),
        }

        SyntaxWalkControl::Continue
    });

    while let Some(statement) = finder.statements.pop() {
        finder.found.extend(statement.into_found());
    }

    finder.found.sort_by_key(|parentheses| parentheses.opening.start());

    finder.found
}

/// Looks at each node and token of a source once.
struct Finder<'syntax> {
    /// The nodes around the current place, from the outside in.
    around: Vec<Around<'syntax>>,
    /// The statements around the current place, from the outside in. The first one stands for everything else.
    statements: Vec<Statement>,
    /// How many `{` came before the current place.
    braces: usize,
    /// How many `..` came before the current place.
    ranges: usize,
    /// Whether only `)` came after the `>` of generic arguments.
    ends_with_arguments: bool,
    found: Vec<UnnecessaryParentheses>,
}

struct Around<'syntax> {
    node: SyntaxNodeView<'syntax>,
    braces: usize,
    ranges: usize,
}

/// What one statement holds besides the statements inside it.
#[derive(Default)]
struct Statement {
    found: Vec<UnnecessaryParentheses>,
    /// The parentheses that ended right before the current place, after generic arguments. The next token decides.
    undecided: Option<UnnecessaryParentheses>,
    comparisons: Comparisons,
}

/// How far the comparisons of a statement look like generic arguments.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum Comparisons {
    #[default]
    None,
    /// A `<` came.
    Opened,
    /// A `>` came after it, and the next token decides.
    Closed,
    /// A token came that can follow generic arguments.
    CouldBeArguments,
}

impl Statement {
    /// Parentheses between a `<` and a later `>` can be all that keeps two comparisons apart, as in
    /// `choose((a < b), c > (d + 1) * 2)`. All of them stay then.
    fn into_found(self) -> Vec<UnnecessaryParentheses> {
        if self.comparisons == Comparisons::CouldBeArguments {
            Vec::new()
        } else {
            self.found
        }
    }

    /// Generic arguments end only before some tokens, so `(SIZE<4>) + 1` needs its parentheses and `f((SIZE<4>))`
    /// doesn't.
    fn decide(&mut self, next: SyntaxKind) {
        if let Some(parentheses) = self.undecided.take()
            && GENERIC_ARGUMENT_LIST_FOLLOWERS.contains(&next)
        {
            self.found.push(parentheses);
        }
    }
}

impl<'syntax> Finder<'syntax> {
    fn enter(&mut self, node: SyntaxNodeView<'syntax>) {
        if node.kind() == SyntaxKind::BlockItem {
            self.statements.push(Statement::default());
        }

        self.around.push(Around { node, braces: self.braces, ranges: self.ranges });
    }

    fn pass(&mut self, token: SyntaxKind) {
        self.braces += usize::from(token == SyntaxKind::OpenBraceToken);
        self.ranges += usize::from(token == SyntaxKind::DotDotToken);

        let is_operator = self
            .around
            .last()
            .is_some_and(|around| around.node.kind() == SyntaxKind::Expression);

        self.ends_with_arguments = match token {
            SyntaxKind::GreaterToken => !is_operator,
            SyntaxKind::CloseParenToken => self.ends_with_arguments,
            _ => false,
        };

        let statement = self.statements.last_mut().expect("the outermost statement stays");

        statement.decide(token);

        statement.comparisons = match (statement.comparisons, token) {
            (Comparisons::Closed, next) if GENERIC_ARGUMENT_LIST_FOLLOWERS.contains(&next) => {
                Comparisons::CouldBeArguments
            }
            (Comparisons::None, SyntaxKind::LessToken) if is_operator => Comparisons::Opened,
            (Comparisons::Opened, SyntaxKind::GreaterToken) if is_operator => Comparisons::Closed,
            (Comparisons::Closed, _) => Comparisons::Opened,
            (comparisons, _) => comparisons,
        };
    }

    fn leave(&mut self) {
        let left = self.around.pop().expect("a walk leaves only what it entered");

        if left.node.kind() == SyntaxKind::BlockItem {
            let statement = self.statements.pop().expect("each block item has a statement");

            self.found.extend(statement.into_found());
        }

        // A `{` would begin the block of an `if`.
        if left.node.kind() != SyntaxKind::GroupedExpression || self.braces != left.braces {
            return;
        }

        if let Some(group) = left.node.cast::<GroupedExpressionSyntax>()
            && let Some(use_of) = use_of_parentheses(&group, &self.around, self.ranges != left.ranges)
        {
            let statement = self.statements.last_mut().expect("the outermost statement stays");

            let parentheses = UnnecessaryParentheses {
                opening: group.open_paren_token().range(),
                closing: group.close_paren_token().range(),
                use_of,
            };

            if self.ends_with_arguments {
                statement.undecided = Some(parentheses);
            } else {
                statement.found.push(parentheses);
            }
        }
    }
}

/// Returns `text`, the text of a source, without some of its unnecessary parentheses.
pub fn remove_parentheses(text: &str, parentheses: impl IntoIterator<Item = UnnecessaryParentheses>) -> String {
    let mut removed = parentheses
        .into_iter()
        .flat_map(|parentheses| [parentheses.opening, parentheses.closing])
        .map(|range| range.start().bytes() as usize..range.end().bytes() as usize)
        .collect::<Vec<_>>();

    removed.sort_by_key(|range| range.start);

    let mut kept = String::with_capacity(text.len());
    let mut position = 0;

    for (index, range) in removed.iter().enumerate() {
        kept.push_str(&text[position..range.start]);
        position = range.end;

        // The last one of several neighbors decides, because only then the next token that stays follows.
        if removed.get(index + 1).is_none_or(|next| next.start != position) {
            kept.push_str(separator(&kept, &text[position..]));
        }
    }

    kept.push_str(&text[position..]);

    kept
}

/// Returns what the parentheses of a group do for a reader, or nothing when the program needs them.
fn use_of_parentheses(
    group: &GroupedExpressionSyntax,
    around: &[Around<'_>],
    holds_range: bool,
) -> Option<ParenthesesUse> {
    // The group is the whole of a primary expression, which is the whole of an expression or the start of a postfix one.
    let [
        ..,
        Around { node: whole, .. },
        Around { node: expression, .. },
        _,
    ] = around
    else {
        return None;
    };

    let content = innermost(group.expression());

    // An assignment would become a named argument.
    let is_assignment = content
        .operator_token()
        .is_some_and(|operator| is_assignment_operator(operator.kind()));

    if group.is_recovered() || is_assignment || content.let_keyword().is_some() {
        return None;
    }

    if whole.kind() != SyntaxKind::Expression {
        return use_in_place(whole.kind(), &content, holds_range);
    }

    let whole = whole.cast::<ExpressionSyntax>()?;

    let Some(operator) = whole.operator_token() else {
        return use_before_postfix(&whole, &content);
    };

    let is_left = whole.expressions().count() == 2 && expression.full_range().start() == whole.full_range().start();

    // The value of a `let` in a condition ends before the `&&` that follows.
    if is_assignment_operator(operator.kind()) && !is_left && whole.let_keyword().is_none() {
        return Some(ParenthesesUse::Nothing);
    }

    if is_single_value(&content) {
        return Some(ParenthesesUse::Nothing);
    }

    let is_prefix = whole.expressions().count() == 1 && operator.kind() != SyntaxKind::MatchesKeyword;

    (!is_prefix && applies_first(&content, operator.kind(), is_left)).then_some(ParenthesesUse::ShowsOrder)
}

/// Returns the expression in a row of groups, as `value` in `((value))`.
fn innermost(mut content: ExpressionSyntax) -> ExpressionSyntax {
    while let Some(inner) = content
        .primary_expression()
        .and_then(|primary| primary.grouped_expressions().next())
    {
        content = inner.expression();
    }

    content
}

/// Decides about a group that is the whole expression of a node other than an expression.
fn use_in_place(place: SyntaxKind, content: &ExpressionSyntax, holds_range: bool) -> Option<ParenthesesUse> {
    let ends_by_itself = match place {
        SyntaxKind::Argument
        | SyntaxKind::ArrayExpression
        | SyntaxKind::AssertionExpression
        | SyntaxKind::BreakExpression
        | SyntaxKind::ConstantDeclaration
        | SyntaxKind::EnsuresClause
        | SyntaxKind::GroupedExpression
        | SyntaxKind::IterationSource
        | SyntaxKind::LocalBindingDeclaration
        | SyntaxKind::MatchArm
        | SyntaxKind::MatchSubject
        | SyntaxKind::PanicExpression
        | SyntaxKind::Parameter
        | SyntaxKind::PredicateDeclaration
        | SyntaxKind::RequiresClause
        | SyntaxKind::ReturnExpression
        | SyntaxKind::SequencedExpression
        | SyntaxKind::StaticDeclaration
        | SyntaxKind::StructFieldDeclaration
        | SyntaxKind::StructFieldInitializer
        | SyntaxKind::TemplateValue
        | SyntaxKind::TraitConstantMemberDeclaration
        | SyntaxKind::TraitPredicateMemberDeclaration
        | SyntaxKind::TupleExpression
        | SyntaxKind::TypeFormArgument
        | SyntaxKind::UnionPayloadField
        | SyntaxKind::WhenClause
        | SyntaxKind::WithExpression
        | SyntaxKind::YieldExpression => true,
        // A `..` between brackets selects a slice, and a condition can't contain one.
        SyntaxKind::ConditionalExpression
        | SyntaxKind::ElementIndexOperation
        | SyntaxKind::SliceIndexOperation
        | SyntaxKind::WhileExpression => !holds_range,
        // These cover everything that follows, so parentheses around more than one value show how far they reach.
        SyntaxKind::AwaitExpression
        | SyntaxKind::BorrowExpression
        | SyntaxKind::CatchExpression
        | SyntaxKind::ResultPropagationExpression
        | SyntaxKind::TrustBoundaryExpression => is_single_value(content),
        _ => false,
    };

    ends_by_itself.then_some(ParenthesesUse::Nothing)
}

/// Decides about a group that `.`, `[`, `(`, `?` or `as` follows. Only a name alone means the same without parentheses in
/// front of each member. A call of `(value.step)()` calls what the field holds, for example.
fn use_before_postfix(whole: &ExpressionSyntax, content: &ExpressionSyntax) -> Option<ParenthesesUse> {
    let is_needless = if whole.conversion_operations().next().is_some() {
        is_single_value(content)
    } else {
        let selects = whole.member_access_operations().next().is_some()
            || whole.target_selection_operations().next().is_some()
            || whole.element_index_operations().next().is_some()
            || whole.slice_index_operations().next().is_some();

        let mut tokens = content.tokens().map(|token| token.kind());

        let is_name = matches!(tokens.next(), Some(SyntaxKind::IdentifierToken | SyntaxKind::SelfValueKeyword))
            && tokens.next().is_none();

        selects && is_name && whole.trait_applications().next().is_none()
    };

    is_needless.then_some(ParenthesesUse::Nothing)
}

/// Whether an expression is one value that no operator around it can take apart, such as `count`, `1` or `list.len()`.
/// An `internal` in front of one reads as if it covered what follows, so it doesn't count.
fn is_single_value(content: &ExpressionSyntax) -> bool {
    if content.operator_token().is_some() || content.conversion_operations().next().is_some() {
        return false;
    }

    if content
        .tokens()
        .next()
        .is_some_and(|token| token.kind() == SyntaxKind::InternalKeyword)
    {
        return false;
    }

    content.primary_expression().is_none_or(|primary| {
        primary_kind(&primary).is_some_and(|kind| {
            matches!(
                kind,
                SyntaxKind::AbsenceExpression
                    | SyntaxKind::AccessExpression
                    | SyntaxKind::ArrayExpression
                    | SyntaxKind::LiteralExpression
                    | SyntaxKind::TemplateExpression
                    | SyntaxKind::TupleExpression
                    | SyntaxKind::TypeFormConstructionExpression
                    | SyntaxKind::UnitExpression
            )
        })
    })
}

fn primary_kind(primary: &PrimaryExpressionSyntax) -> Option<SyntaxKind> {
    let mut kind = None;

    walk_direct_child_nodes(primary, |node| {
        kind = Some(node.kind());

        SyntaxWalkControl::Stop
    });

    kind
}

/// Whether the operation in a group still applies before the operator next to it when the parentheses go.
fn applies_first(content: &ExpressionSyntax, operator: SyntaxKind, is_left: bool) -> bool {
    if reaches_over_what_follows(content) {
        return false;
    }

    let Some(outer) = binding_strength(operator) else {
        return false;
    };

    // No operator is stronger than a conversion.
    if content.conversion_operations().next().is_some() {
        return true;
    }

    let Some(inner) = content.operator_token() else {
        return false;
    };

    if inner.kind() == SyntaxKind::DotDotToken || starts_with_pattern_test(content) {
        return false;
    }

    let is_prefix = content.expressions().count() == 1 && inner.kind() != SyntaxKind::MatchesKeyword;

    if is_prefix {
        return !is_left || operator != SyntaxKind::StarStarToken;
    }

    binding_strength(inner.kind()).is_some_and(|inner| {
        if is_left {
            inner.stays_together_before(outer)
        } else {
            inner.stays_together_after(outer)
        }
    })
}

/// Whether an expression ends with one that takes everything after it, such as `trusted` or `try`.
fn reaches_over_what_follows(content: &ExpressionSyntax) -> bool {
    if let Some(primary) = content.primary_expression() {
        return !is_single_value(content) && primary.grouped_expressions().next().is_none();
    }

    content.operator_token().is_some()
        && content
            .expressions()
            .last()
            .is_some_and(|last| reaches_over_what_follows(&last))
}

/// Whether an operation continues after a pattern test, as in `shape matches Circle(_) + 1`. Every operator continues
/// one, whatever its strength, so the last operator says nothing about the whole.
fn starts_with_pattern_test(content: &ExpressionSyntax) -> bool {
    let mut operation = content.expressions().next();

    while let Some(left) = operation {
        if left
            .operator_token()
            .is_some_and(|operator| operator.kind() == SyntaxKind::MatchesKeyword)
        {
            return true;
        }

        operation = left.expressions().next();
    }

    false
}

/// Returns what has to stand between two texts so that the tokens where they meet don't become one.
fn separator(before: &str, after: &str) -> &'static str {
    let before = before.chars().next_back();
    let after = after.chars().next();

    let is_word = |character: char| character.is_alphanumeric() || character == '_';
    let is_operator = |character: char| character.is_ascii_punctuation() && !"_()[]{},;\"'`".contains(character);

    match (before, after) {
        (Some(before), Some(after))
            if is_word(before) && is_word(after) || is_operator(before) && is_operator(after) =>
        {
            " "
        }
        _ => "",
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use bray_syntax::{
        ExpressionSyntax, SyntaxKind, SyntaxNodeView, SyntaxWalkControl, SyntaxWalkEvent, walk_source_unit,
    };
    use bray_testing::test_source_store;

    use super::{ParenthesesUse, remove_parentheses, unnecessary_parentheses};
    use crate::parser::parse_compilation_unit;

    #[test]
    fn parentheses_around_a_whole_expression_or_one_value_do_nothing() {
        for (source, expected) in [
            ("return (left + right);", "return left + right;"),
            ("return(value);", "return value;"),
            ("return ((value));", "return value;"),
            ("let total = (left + right);", "let total = left + right;"),
            ("total = (left + right);", "total = left + right;"),
            ("if (ready) { stop(); }", "if ready { stop(); }"),
            ("while (left < right) { step(); }", "while left < right { step(); }"),
            ("match (shape) { case _ {} }", "match shape { case _ {} }"),
            ("for item in (items) { use(item); }", "for item in items { use(item); }"),
            ("for item in (0..count) { use(item); }", "for item in 0..count { use(item); }"),
            ("print((left + right), (name));", "print(left + right, name);"),
            ("print(value = (left + right));", "print(value = left + right);"),
            ("let list = [(first), (second + 1)];", "let list = [first, second + 1];"),
            ("let value = items[(index + 1)];", "let value = items[index + 1];"),
            ("let value = items[(start)..(end)];", "let value = items[start..end];"),
            ("let value = (count) + (items.len());", "let value = count + items.len();"),
            ("let value = -(count);", "let value = -count;"),
            ("let value = &(count);", "let value = &count;"),
            ("let value = (count) as u64;", "let value = count as u64;"),
            ("let value = try (read());", "let value = try read();"),
            ("let value = (name).len();", "let value = name.len();"),
            ("let value = ((left + right)) * 2;", "let value = (left + right) * 2;"),
            ("assert((left < right));", "assert(left < right);"),
            ("(count) += 1;", "count += 1;"),
            ("let value = first<T>((item));", "let value = first<T>(item);"),
            ("if (a < b) { first<T>(item); }", "if a < b { first<T>(item); }"),
            ("return (SIZE<4>);", "return SIZE<4>;"),
            ("return ((SIZE<4>)) + 1;", "return (SIZE<4>) + 1;"),
        ] {
            assert_eq!(rewritten(source, &[ParenthesesUse::Nothing]), expected);
        }
    }

    #[test]
    fn parentheses_that_show_the_order_are_told_apart() {
        for (source, expected) in [
            ("return (a && b) || c;", "return a && b || c;"),
            ("return a || (b && c);", "return a || b && c;"),
            ("return (a == b) && (c != d);", "return a == b && c != d;"),
            ("return (a * b) + c;", "return a * b + c;"),
            ("return (a + b) - c;", "return a + b - c;"),
            ("return a -(-b);", "return a - -b;"),
            ("return (a as u64) + b;", "return a as u64 + b;"),
            ("return (a as usize) < b;", "return a as usize < b;"),
            ("return a ** (b ** c);", "return a ** b ** c;"),
        ] {
            assert_eq!(rewritten(source, &[ParenthesesUse::Nothing]), source);

            assert_eq!(
                rewritten(source, &[ParenthesesUse::Nothing, ParenthesesUse::ShowsOrder]),
                expected
            );
        }
    }

    #[test]
    fn needed_parentheses_stay() {
        for source in [
            "return (a || b) && c;",
            "return (a + b) * c;",
            "return a - (b - c);",
            "return (a ** b) ** c;",
            "return (-a) ** b;",
            "return -(a + b);",
            "return (a == b) == c;",
            "return choose((a as usize) < b, c > (d + 1) * 2);",
            "return (SIZE<4>) + 1;",
            "return (a + SIZE<4>) - 1;",
            "return (trusted read()) || c;",
            "return a == (try read());",
            "return !(trusted read());",
            "return trusted (a || b);",
            "return (internal state.count()) == 0;",
            "return &(internal state.count());",
            "return (self.step)();",
            "return (a?.b).c;",
            "return (1).abs();",
            "return items[(0..3)];",
            "return (0..3).count();",
            "return (a + b) as u64;",
            "return choose((a < b), c > (d + 1) * 2);",
            "return choose((a = b));",
            "if let true = (a || b) && c { stop(); }",
            "if (Row { a = 1 }) == row { stop(); }",
            "(match a { case _ { yield 1; } }) + 1;",
            "return (a, b);",
            "return a + (b + c);",
        ] {
            assert_eq!(
                rewritten(source, &[ParenthesesUse::Nothing, ParenthesesUse::ShowsOrder]),
                source
            );
        }
    }

    #[test]
    fn comments_stay_where_their_parentheses_go() {
        assert_eq!(
            rewritten("return (/* why */ value /* done */);", &[ParenthesesUse::Nothing]),
            "return /* why */ value /* done */;"
        );
    }

    #[test]
    fn a_source_means_the_same_without_its_unnecessary_parentheses() {
        let mut sample = Sample { state: 0x2545_F491_4F6C_DD1D };
        let mut compared = 0;

        for _ in 0..20_000 {
            let source = module(&sample.statement());

            let Some(meaning) = meaning(&source) else {
                continue;
            };

            for uses in [
                &[ParenthesesUse::Nothing][..],
                &[ParenthesesUse::Nothing, ParenthesesUse::ShowsOrder],
            ] {
                let changed = without_parentheses(&source, uses);

                assert_eq!(self::meaning(&changed).as_ref(), Some(&meaning), "{source}\n{changed}");
            }

            compared += 1;
        }

        assert!(compared > 5_000, "{compared}");
    }

    #[test]
    fn the_library_and_the_examples_mean_the_same_without_their_unnecessary_parentheses() {
        let repository = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let mut directories = vec![repository.join("library"), repository.join("examples")];
        let mut changed_sources = 0;

        while let Some(directory) = directories.pop() {
            for entry in fs::read_dir(directory).expect("the directory must be readable") {
                let path = entry.expect("the entry must be readable").path();

                if path.is_dir() {
                    directories.push(path);

                    continue;
                }

                if path.extension().is_none_or(|extension| extension != "bray") {
                    continue;
                }

                let source = fs::read_to_string(&path).expect("the source must be readable");
                let path = path.display();

                assert_eq!(without_parentheses(&source, &[ParenthesesUse::Nothing]), source, "{path}");

                let changed = without_parentheses(&source, &[ParenthesesUse::Nothing, ParenthesesUse::ShowsOrder]);

                assert!(meaning(&source).is_some(), "{path}");
                assert_eq!(meaning(&changed), meaning(&source), "{path}");

                changed_sources += usize::from(changed != source);
            }
        }

        assert!(changed_sources > 10, "{changed_sources}");
    }

    fn module(statement: &str) -> String {
        format!("module app; func run() {{ {statement} }}")
    }

    fn rewritten(statement: &str, uses: &[ParenthesesUse]) -> String {
        let changed = without_parentheses(&module(statement), uses);

        assert_eq!(meaning(&changed), meaning(&module(statement)), "{statement}");

        let statement = changed
            .strip_prefix("module app; func run() { ")
            .and_then(|rest| rest.strip_suffix(" }"));

        statement.expect("the function must stay around its statement").to_owned()
    }

    fn without_parentheses(source: &str, uses: &[ParenthesesUse]) -> String {
        let parsed = parse_compilation_unit(&test_source_store([source]));

        let unit = parsed
            .syntax_tree()
            .source_units()
            .first()
            .expect("the text must have a source unit");

        let unnecessary = unnecessary_parentheses(unit)
            .into_iter()
            .filter(|parentheses| uses.contains(&parentheses.use_of()));

        remove_parentheses(source, unnecessary)
    }

    /// Returns the tokens of a source with a pair of brackets around each operation instead of its groups, or nothing
    /// when the source has an error.
    fn meaning(source: &str) -> Option<String> {
        let parsed = parse_compilation_unit(&test_source_store([source]));

        if !parsed.diagnostics().is_empty() {
            return None;
        }

        let unit = parsed
            .syntax_tree()
            .source_units()
            .first()
            .expect("the text must have a source unit");

        let mut text = String::new();
        let mut around = Vec::new();

        walk_source_unit(unit, |event| {
            match event {
                SyntaxWalkEvent::EnterNode(node) => {
                    text.push_str(if is_operation(node) {
                        " ["
                    } else {
                        ""
                    });

                    around.push(node.kind());
                }
                SyntaxWalkEvent::ExitNode(node) => {
                    text.push_str(if is_operation(node) {
                        " ]"
                    } else {
                        ""
                    });

                    around.pop();
                }
                SyntaxWalkEvent::Token(_) if around.last() == Some(&SyntaxKind::GroupedExpression) => {}
                SyntaxWalkEvent::Token(token) => {
                    text.push(' ');
                    text.push_str(token.text());
                }
            }

            SyntaxWalkControl::Continue
        });

        Some(text)
    }

    fn is_operation(node: SyntaxNodeView<'_>) -> bool {
        match node.kind() {
            SyntaxKind::Expression => node.cast::<ExpressionSyntax>().is_some_and(|expression| {
                expression.operator_token().is_some() || expression.conversion_operations().next().is_some()
            }),
            SyntaxKind::PrimaryExpression | SyntaxKind::GroupedExpression | SyntaxKind::AccessExpression => false,
            _ => true,
        }
    }

    /// Writes statements with the same seed in every run.
    struct Sample {
        state: u64,
    }

    impl Sample {
        fn below(&mut self, end: u64) -> u64 {
            self.state ^= self.state << 13;
            self.state ^= self.state >> 7;
            self.state ^= self.state << 17;

            self.state % end
        }

        fn one_of(&mut self, texts: &[&str]) -> String {
            let index = usize::try_from(self.below(texts.len() as u64)).expect("an index must fit");

            texts[index].to_owned()
        }

        fn statement(&mut self) -> String {
            let (first, second) = (self.expression(4), self.expression(3));

            match self.below(20) {
                0 => format!("return {first};"),
                1 => format!("let value = {first};"),
                2 => format!("if {first} {{ {second}; }}"),
                3 => format!("call({first}, {second});"),
                4 => format!("let value = items[{first}];"),
                5 => format!("let list = [{first}, {second}];"),
                6 => format!("for item in {first} {{}}"),
                7 => format!("if let Circle(_) = {first} && {second} {{}}"),
                8 => format!("{first} += {second};"),
                9 => format!("while {first} {{}}"),
                10 => format!("match {first} {{ case _ when {second} {{}} }}"),
                11 => format!("assert({first}, \"text\");"),
                12 => format!("with value = {first} {{}}"),
                13 => format!("let value = f\"{{{first}}}\";"),
                14 => format!("return Row {{ a = {first}, b = {second} }};"),
                15 => format!("let list = [{first}; 4];"),
                16 => format!("let value: List<u8> = {first};"),
                17 => format!("let value = items[{first}..{second}];"),
                18 => format!("return ({first}, {second});"),
                _ => format!("target = {first};"),
            }
        }

        fn expression(&mut self, depth: u32) -> String {
            if depth == 0 {
                return self.one_of(&[
                    "a",
                    "b",
                    "1",
                    "self",
                    "a.b",
                    "f()",
                    "\"text\"",
                    "Row { a = 1 }",
                    "none",
                    "f<T>(a)",
                    "N<4>",
                    "N<List<u8>>",
                    "{ a = 1 }",
                    "[a, b]",
                    "(a, b)",
                    "f\"{a}\"",
                    "box(a)",
                    "internal a.b",
                    "unit",
                    "T(Trait).b",
                    "a.0",
                    "lambda(pos a: u8) -> u8 { return a; }",
                ]);
            }

            let first = self.expression(depth - 1);

            match self.below(16) {
                0..6 => format!("({first})"),
                6..11 => {
                    let operator = self.one_of(&[
                        "||", "&&", "==", "!=", "<", ">", "<=", "|", "^", "&", "<<", ">>", "+", "-", "*", "/", "%",
                        "**", "..",
                    ]);

                    format!("{first} {operator} {}", self.expression(depth - 1))
                }
                11 => format!("{}{first}", self.one_of(&["-", "!", "~"])),
                12 => format!("{first} as {}", self.one_of(&["usize", "List<u8>", "&u8", "u8?"])),
                13 => format!(
                    "{} {first}",
                    self.one_of(&[
                        "trusted", "internal", "try", "catch", "await", "&", "&mut", "parallel"
                    ])
                ),
                14 => format!("{first}{}", self.one_of(&[".name", ".len()", "[a]", "(a)", "?", ".*"])),
                _ => format!("{first} matches Circle(_)"),
            }
        }
    }
}
