use bray_diagnostics::DiagnosticKind;

use super::support::fixtures::source_errors;

const DECLARATIONS: &str = r#"
    module app;

    struct Holder { number: i32; }
    struct Other { number: i32; }
    struct Pair { left: u8; right: u8; }
    union Color { Red; Green; }

    trait Named { func name() -> i32; }
    impl HolderNamed = Holder(Named) { func name() -> i32 { return self.number; } }
    impl OtherNamed = Other(Named) { func name() -> i32 { return self.number; } }

    func unchanged<T>(pos value: T) -> T { return value; }
"#;

fn errors(declarations: &str, body: &str) -> Vec<DiagnosticKind> {
    let source = format!(
        "{DECLARATIONS} {declarations} \
         func caller(pos number: i32, pos small: u8, pos flag: bool, pos holder: Holder, pos other: Other) {{ {body} }}"
    );

    source_errors(&source).into_iter().map(|(kind, _)| kind).collect()
}

/// The parameter types that a call can have, each with arguments that go with it and arguments that don't.
const ARGUMENTS: &[(&str, &[&str], &[&str])] = &[
    (
        "u8",
        &["1", "small", "1 + 2"],
        &["number", "unchanged(1)", "300", "none", "true"],
    ),
    ("i64", &["1", "-1", "~1"], &["number", "1.5"]),
    ("i64?", &["1", "-1", "none"], &["number", "1.5"]),
    ("u8?", &["1", "small", "none"], &["number", "300"]),
    (
        "i64",
        &["if flag { yield 1; } else { yield 2; }", "{ yield -1; }"],
        &["if flag { yield 1; } else { yield number; }"],
    ),
    (
        "i64?",
        &[
            "if flag { yield 1; } else { yield 2; }",
            "if flag { yield 1; } else { yield none; }",
        ],
        &["if flag { yield number; } else { yield none; }"],
    ),
    ("Pair", &["{ left = 1, right = 2 }"], &["{ left = 1 }", ".Red", "1"]),
    ("Color?", &[".Red", "none"], &["{ left = 1, right = 2 }", ".Blue"]),
    ("&u8", &["&1", "&small"], &["&number", "1", "&300"]),
    ("&(u8?)", &[], &["&1", "&small"]),
    ("(&u8)?", &["&1", "&small", "none"], &["&number"]),
    ("box u8", &["box(1)", "box(small)"], &["box(number)", "1", "box(300)"]),
    ("(box u8)?", &["box(1)", "none"], &["box(number)"]),
    ("box (u8?)", &["box(1)", "box(small)", "box(none)"], &["box(number)"]),
    ("&box u8", &["&box(1)"], &["box(1)", "&box(number)"]),
    ("&[u8; 2]", &["&[1, 2]", "&[1; 2]"], &["&[1, number]", "&[1, 2, 3]"]),
    (
        "[u8?; 2]",
        &["[1, none]", "[small, unchanged(small)]", "[1; 2]"],
        &["[number, 1]", "[1, 2, 3]"],
    ),
    ("([u8; 2])?", &["[1, 2]", "none"], &["[number, 1]"]),
    (
        "(u8, i32?)",
        &["(1, number)", "(small, none)", "(1, 2)"],
        &["(number, 1)", "(1, 2, 3)", "1"],
    ),
    ("&(u8, i32?)", &["&(1, number)"], &["&(number, 1)", "(1, number)"]),
    ("&view Named", &["&holder", "&other"], &["&number", "holder"]),
    ("(&view Named)?", &["&holder", "none"], &["&number"]),
    ("&(u8, &view Named)", &["&(1, &holder)"], &["&(1, &number)"]),
    (
        "[&view Named; 1]",
        &["[&holder]", "[&holder; 1]"],
        &["[&number]", "[&holder, &holder]"],
    ),
    (
        "[&view Named; 2]",
        &["[&holder; 2]", "[&holder, &holder]", "[&holder, &other]"],
        &["[&holder, &number]", "[&holder]"],
    ),
    (
        "([&view Named; 2], u8)",
        &["([&holder, &other], 1)"],
        &["([&holder, &other], number)"],
    ),
];

/// Returns the declarations of a function and of overloads that take the same argument. `several` has a candidate that
/// never takes one argument. `beside_generic` takes a second argument, which its generic candidate never accepts.
fn callables(parameter: &str) -> String {
    format!(
        "func direct(pos value: {parameter}) -> i32 {{ return 1; }} \
         func only(pos value: {parameter}) -> i32 {{ return 1; }} \
         overload single = {{ only }} \
         func one(pos value: {parameter}) -> i32 {{ return 1; }} \
         func two(pos value: i32, pos other: i32) -> i32 {{ return 1; }} \
         overload several = {{ one, two }} \
         struct Mark<T> {{ value: T; }} \
         func marked(pos value: {parameter}, pos other: i32) -> i32 {{ return 1; }} \
         func generic<T>(pos value: T, pos other: &Mark<T>) -> i32 with(disposable<T>()) {{ return 1; }} \
         overload beside_generic = {{ marked, generic }}"
    )
}

#[test]
fn an_overload_accepts_an_argument_exactly_where_a_direct_call_does() {
    let mut failing = Vec::new();

    for &(parameter, accepted, rejected) in ARGUMENTS {
        let declarations = callables(parameter);

        let arguments = accepted
            .iter()
            .map(|argument| (argument, true))
            .chain(rejected.iter().map(|argument| (argument, false)));

        for (argument, is_accepted) in arguments {
            for (callee, other) in [
                ("direct", ""),
                ("single", ""),
                ("several", ""),
                ("beside_generic", ", 1"),
            ] {
                let errors = errors(&declarations, &format!("let result: i32 = {callee}({argument}{other});"));

                if errors.is_empty() != is_accepted {
                    failing.push(format!("{callee}({argument}) with a parameter of type {parameter}: {errors:?}"));
                }
            }
        }
    }

    assert!(failing.is_empty(), "{failing:#?}");
}

#[test]
fn a_construction_without_a_type_name_rules_out_other_parameters() {
    let declarations = r#"
        func pair(pos value: i32, pos other: Pair) -> i32 { return 1; }
        func color(pos value: i32, pos other: Color?) -> i32 { return 1; }
        func alike<T>(pos value: T, pos other: T) -> i32 with(disposable<T>()) { return 1; }
        overload take = { pair, color, alike }
    "#;

    for argument in ["{ left = 1, right = 2 }", ".Green"] {
        let errors = errors(declarations, &format!("let result = take(number, {argument});"));

        assert_eq!(errors, [], "{argument}");
    }
}

/// These arguments decide no generic parameter, so the generic candidate is never selected.
#[test]
fn a_generic_candidate_that_nothing_decides_leaves_the_call_to_the_others() {
    for (parameter, argument) in [
        ("Color", ".Red"),
        ("Pair", "{ left = 1, right = 2 }"),
        ("&[(&view Named)?; 1]", "&[none]"),
        ("u8?", "none"),
    ] {
        let declarations = format!(
            "func named(pos value: {parameter}, pos other: i32?) -> i32 {{ return 1; }} \
             func generic<T>(pos value: T, pos other: (&T)?) -> i32 with(disposable<T>()) {{ return 1; }} \
             overload choose = {{ named, generic }}"
        );

        let errors = errors(&declarations, &format!("let result = choose({argument}, none);"));

        assert_eq!(errors, [], "{argument}");
    }
}

/// Each of these calls gives an argument a type that depends on the candidates, while the candidates depend on that type.
#[test]
fn a_check_ends_when_arguments_and_candidates_depend_on_each_other() {
    let declarations = r#"
        func boxed<T>(pos value: box T, pos others: [T; 2]) -> i32 with(disposable<T>()) { return 1; }
        func plain<T>(pos value: T, pos others: [T; 2]) -> i32 with(disposable<T>()) { return 1; }
        overload pick = { boxed, plain }

        func borrowed<T>(pos value: &T, pos other: T) -> i32 with(disposable<T>()) { return 1; }
        func seen<T>(pos value: (&view Named)?, pos other: T) -> T? with(disposable<T>()) { return none; }
        func flagged(pos value: bool, pos other: &view Named) -> i32 { return 1; }
        overload settle = { borrowed, seen, flagged }

        func lent<T>(pos value: T?, pos other: &T) -> i32 with(disposable<T>()) { return 1; }
        func counted<T>(pos value: T?, pos other: u8) -> i32 with(disposable<T>()) { return 1; }
        overload choose = { lent, counted }

        func views(pos value: [(&view Named)?; 3]) -> i32 { return 1; }
    "#;

    for (body, is_accepted) in [
        ("let result = settle(&holder, 300);", true),
        ("let result = pick([1, 2], [box(1)]);", false),
        ("let result = choose(1, box(1));", false),
        (
            "let result = views(if flag { yield if flag { yield [&number, &number, &number]; } else { \
             yield [unchanged(&holder), &holder, if flag { yield &holder; } else { yield &other; }]; }; } \
             else { yield [unchanged(1), 300, small]; });",
            false,
        ),
    ] {
        let errors = errors(declarations, body);

        assert_eq!(errors.is_empty(), is_accepted, "{body}\n{errors:?}");
    }
}

/// A view that was selected for a borrow must not outlive the context that expected it.
#[test]
fn a_borrow_gives_up_a_view_that_its_context_no_longer_expects() {
    let declarations = r#"
        impl Holder
        {
            static func paired(pos value: (&view Named, u8), pos other: i32? = none) -> i32 { return 1; }
            static func numbered(pos value: bool, pos other: i64) -> i32 { return 1; }
            overload late = { paired, numbered }
        }
    "#;

    assert_eq!(
        errors(declarations, "let result = Holder.late((&holder, 1));"),
        [DiagnosticKind::CheckingIncompatibleCandidate],
    );
}

#[test]
fn a_candidate_with_other_parameters_gives_an_argument_no_type() {
    let declarations = r#"
        func one<T>(pos value: T?) -> i32 with(disposable<T>()) { return 1; }
        func two(pos value: u8?, pos other: i32) -> i32 { return 1; }
        overload unknown = { one, two }
    "#;

    assert_eq!(
        errors(declarations, "let result = unknown(none);"),
        [DiagnosticKind::CheckingCannotInferExpressionType],
    );
}

/// The error of an argument says enough. A generic candidate can still take the argument, so no other one is wrong.
#[test]
fn an_argument_with_an_error_blames_no_candidate() {
    let declarations = r#"
        func borrowed<T>(pos value: &Holder, pos other: T) -> i32 with(disposable<T>()) { return 1; }
        func flagged(pos value: bool, pos other: i32) -> i32 { return 1; }
        overload choose = { borrowed, flagged }

        func counted(pos value: i32) -> i32 { return 1; }
    "#;

    for body in [
        "let result = choose(&holder, missing);",
        "let result = choose(&holder, .Missing);",
        "let result = counted(.Missing);",
    ] {
        let errors = errors(declarations, body);

        assert_eq!(errors.len(), 1, "{body}: {errors:?}");
    }
}

#[test]
fn a_borrow_forgets_the_view_of_a_candidate_that_is_ruled_out_later() {
    let declarations = "
        func alike<T>(pos value: &Holder, pos other: T) -> i32 with(disposable<T>()) { return 1; }
        func named(pos value: &view Named, pos other: bool) -> i32 { return 1; }
        overload choose = { alike, named }
    ";

    assert_eq!(errors(declarations, "let result = choose(&holder, Holder { number = 1 });"), []);
}

/// `true` never goes to an `i32`, so only the other candidate says what the literals are.
#[test]
fn a_generic_candidate_that_a_typed_argument_rules_out_decides_nothing() {
    let declarations = "
        func by_value(pos flag: bool, pos value: u8) -> i32 { return 1; }
        func by_borrow(pos flag: bool, pos value: &u8) -> i32 { return 1; }
        func other<T>(pos number: i32, pos value: T) -> i32 with(disposable<T>()) { return 1; }
        func another<T>(pos number: i32, pos value: T) -> i32 with(disposable<T>()) { return 1; }
        overload choose = { by_value, other }
        overload choose_borrow = { by_borrow, another }
    ";

    for call in [
        "choose(true, { yield { yield 1; }; })",
        "choose(true, 1 + { yield 1; })",
        "choose_borrow(true, &{ yield 1; })",
    ] {
        assert_eq!(errors(declarations, &format!("let result = {call};")), [], "{call}");
    }

    assert_eq!(
        errors(declarations, "let result = choose(small, 1);"),
        [DiagnosticKind::CheckingIncompatibleCandidate]
    );
}

#[test]
fn a_call_waits_until_the_calls_in_its_arguments_are_selected() {
    let declarations = "
        struct Mark<T> { value: T; }

        func seen<T>(pos value: &T) -> i32 { return 1; }
        func byte(pos value: u8?) -> u8 { return 1; }
        func marked(pos value: Mark<i32>) -> i64 { return 1; }
        overload take = { seen, byte, marked }

        func every<T>(pos value: T, pos other: i32) -> i32 with(disposable<T>()) { return 1; }
        func flagged(pos value: bool, pos other: i64) -> i32 { return 1; }
        overload choose = { every, flagged }
    ";

    for call in [
        "choose(take(none), 1)",
        "choose(take({ value = 1 }), 1)",
        "choose({ yield take(none); }, 1)",
    ] {
        assert_eq!(errors(declarations, &format!("let result = {call};")), [], "{call}");
    }
}

/// The candidates have several types for the argument, so its literals have their default types when one is selected.
#[test]
fn every_literal_gives_up_its_default_type_for_the_selected_candidate() {
    for (parameter, argument) in [
        ("c64", "1.5 + 2.0i"),
        ("c64?", "1.5 + 2.0i"),
        ("(c64, u8)", "(1.5 + 2.0i, 1)"),
        ("r32", "{ yield { yield 1.5; }; }"),
        ("r32", "if flag { yield { yield 1.5; }; } else { yield 2.5; }"),
        ("&r32", "&{ yield 1.5; }"),
    ] {
        let declarations = format!(
            "func narrow(pos value: {parameter}) -> i32 {{ return 1; }} \
             func whole<T>(pos value: T) -> i32 with(disposable<T>(), integer<T>()) {{ return 1; }} \
             overload choose = {{ narrow, whole }}"
        );

        let errors = errors(&declarations, &format!("let result = choose({argument});"));

        assert_eq!(errors, [], "{parameter}: {argument}");
    }
}

#[test]
fn the_first_argument_decides_a_generic_parameter_although_its_type_is_found_later() {
    let declarations = "
        func both<T>(pos left: T, pos right: T) -> i32 with(disposable<T>()) { return 1; }
        func wrapped(pos value: i32) -> i32? { return value; }
    ";

    for call in [
        "both(wrapped(number), number)",
        "both((wrapped(number), 1), (number, 1))",
        "both({ yield wrapped(number); }, number)",
        "both(1, small)",
        "both(none, wrapped(number))",
    ] {
        assert_eq!(errors(declarations, &format!("let result = {call};")), [], "{call}");
    }
}

#[test]
fn a_construction_without_generic_arguments_rules_out_other_types() {
    let declarations = "
        struct Mark<T> { value: T; }
        union Slot<T> { Full(pos value: T); Empty; }

        func marked(pos value: Mark<u8>, pos other: i32) -> i32 { return 1; }
        func filled(pos value: Slot<u8>, pos other: i32) -> i32 { return 1; }
        func alike<T>(pos value: T, pos other: T) -> i32 with(disposable<T>()) { return 1; }
        overload choose = { marked, filled, alike }
    ";

    for call in [
        "choose(Mark { value = 1 }, 1)",
        "choose(Slot.Full(1), 1)",
        "choose(Slot.Empty, 1)",
    ] {
        assert_eq!(errors(declarations, &format!("let result = {call};")), [], "{call}");
    }
}

#[test]
fn a_borrow_of_a_construction_or_of_a_choice_takes_the_type_of_its_place() {
    let declarations = "
        func number_of(pos value: &i64) -> i32 { return 1; }
        func pair_of(pos value: &Pair) -> i32 { return 1; }
        func color_of(pos value: &Color) -> i32 { return 1; }
        overload choose = { number_of, pair_of, color_of }
    ";

    for call in [
        "choose(&{ left = 1, right = 2 })",
        "choose(&.Red)",
        "choose(&if flag { yield 1; } else { yield 2; })",
    ] {
        assert_eq!(errors(declarations, &format!("let result = {call};")), [], "{call}");
    }
}

/// `Mark { value = 1 }` gets its generic argument from its place, so it decides no generic parameter.
#[test]
fn a_construction_without_generic_arguments_has_no_type_by_itself() {
    let declarations = "
        struct Mark<T> { value: T; }
        union Slot<T> { Full(pos value: T); Empty; }

        func alike<T>(pos value: T, pos other: T) -> i32 with(disposable<T>()) { return 1; }
        func marks(pos value: Mark<u8>, pos other: Mark<i32>) -> i32 { return 1; }
        func slots(pos value: Slot<u8>, pos other: Slot<i32>) -> i32 { return 1; }
        overload choose = { alike, marks, slots }
    ";

    for call in [
        "choose(Mark { value = 1 }, { value = 1 })",
        "choose(Mark { value = 1 }, Mark { value = 1 })",
        "choose(Slot.Full(1), .Empty)",
        "choose(Slot.Empty, Empty)",
    ] {
        assert_eq!(errors(declarations, &format!("let result = {call};")), [], "{call}");
    }
}

#[test]
fn a_box_from_a_block_or_a_choice_takes_the_type_of_its_place() {
    let declarations = "func stored(pos value: box (i32?)) -> i32 { return 1; }";

    for value in [
        "{ yield box(number); }",
        "if flag { yield box(number); } else { yield box(none); }",
        "{ yield { yield box(number); }; }",
    ] {
        assert_eq!(errors("", &format!("let result: box (i32?) = {value};")), [], "{value}");
        assert_eq!(errors(declarations, &format!("let result = stored({value});")), [], "{value}");
    }

    assert_eq!(errors("", "let result: box box (i32?) = box({ yield box(number); });"), []);
}

/// `take(none)` is a `u8`, because nothing else in the call can decide the type of the other candidate.
#[test]
fn a_call_that_waits_for_nothing_decides_the_literals_around_it() {
    let declarations = "
        func seen<T>(pos value: &T) -> i32 { return 1; }
        func byte(pos value: u8?) -> u8 { return 1; }
        overload take = { seen, byte }

        func both<T>(pos left: T, pos right: T) -> i32 with(disposable<T>()) { return 1; }

        func small_first<T>(pos value: u8, pos other: T) -> i32 with(disposable<T>()) { return 1; }
        func flags(pos value: bool, pos other: bool) -> i32 { return 1; }
        overload choose = { small_first, flags }
    ";

    for value in [
        "take(none) + 1",
        "1 + take(none)",
        "[1, take(none)]",
        "if flag { yield 1; } else { yield take(none); }",
        "both(take(none), 1)",
        "both(1, take(none))",
        "choose(1 + { yield 1; }, take(none))",
    ] {
        assert_eq!(errors(declarations, &format!("let result = {value};")), [], "{value}");
    }
}

#[test]
fn empty_braces_give_up_the_type_unit_for_the_type_of_their_place() {
    let declarations = "
        struct Options { size: i32 = 1; }

        func both<T>(pos left: T, pos right: T) -> i32 with(disposable<T>()) { return 1; }
        func one(pos value: Options) -> i32 { return 1; }
        func pairs<T>(pos value: [T; 2]) -> i32 with(disposable<T>()) { return 1; }
        overload choose = { one, pairs }
    ";

    for call in [
        "both({}, Options {})",
        "both(Options {}, {})",
        "both({}, {})",
        "choose({})",
        "choose([{}, {}])",
    ] {
        assert_eq!(errors(declarations, &format!("let result = {call};")), [], "{call}");
    }
}

#[test]
fn a_borrow_of_none_goes_only_to_a_borrow() {
    let declarations = "
        func lent(pos value: r32, pos other: &(i32?)) -> i32 { return 1; }
        func alike<T>(pos value: T, pos other: T) -> i32 with(disposable<T>()) { return 1; }
        overload choose = { lent, alike }
    ";

    assert_eq!(errors(declarations, "let result = choose(1.5, &none);"), []);
}

/// A block or an `if` makes a new value, which can be nullable.
#[test]
fn a_borrow_of_a_value_from_a_block_matches_the_nullable_type() {
    let declarations = "
        func lent(pos value: &(i32?)) -> i32 { return 1; }
        func two(pos value: bool, pos other: i32) -> i32 { return 1; }
        func other(pos value: bool) -> i32 { return 1; }
        overload choose = { lent, two }
        func lent_again(pos value: &(i32?)) -> i32 { return 1; }
        overload choose_again = { lent_again, other }
    ";

    for value in [
        "&{ yield 1; }",
        "&{ yield number; }",
        "&if flag { yield number; } else { yield none; }",
    ] {
        for call in ["lent", "choose", "choose_again"] {
            let statement = format!("let result = {call}({value});");

            assert_eq!(errors(declarations, &statement), [], "{statement}");
        }
    }

    for call in ["lent", "choose", "choose_again"] {
        assert_eq!(
            errors(declarations, &format!("let result = {call}(&number);")).len(),
            1,
            "{call}"
        );
    }
}

#[test]
fn a_wrong_value_inside_an_array_gives_one_error() {
    assert_eq!(
        errors(
            "",
            "let result: [Pair; 1] = [if flag { yield small; } else { yield { left = 1, right = 2 }; }];"
        ),
        [DiagnosticKind::CheckingIncompatibleExpressionType]
    );
}

#[test]
fn a_number_decides_a_generic_parameter_only_when_nothing_else_does() {
    let declarations = "
        struct Options { size: i32 = 1; }

        func both<T>(pos left: T, pos right: T) -> i32 with(disposable<T>()) { return 1; }
        func after<T>(pos value: T, pos parts: (Pair, T)) -> i32 with(disposable<T>()) { return 1; }
        func after_choice<T>(pos value: T, pos parts: (i32?, T)) -> i32 with(disposable<T>()) { return 1; }
    ";

    for body in [
        "let maybe: i32? = number; let result = both(1, maybe);",
        "let maybe: i32? = number; let result = both(maybe, 1);",
        "let maybe: i32? = number; let result = both((1, 2), (maybe, maybe));",
        "let maybe: i32? = number; let result = both({ yield 1; }, maybe);",
        "let maybe: Options? = Options {}; let result = both({}, maybe);",
        "let maybe: Options? = Options {}; let result = both(maybe, {});",
        "let result = both(1 + { yield 1; }, small);",
        "let result = both(small, 1 + { yield 1; });",
        "let result = both(~{ yield 1; }, small);",
        "let result = both(1 + if flag { yield 1; } else { yield 2; }, small);",
        "let result = both({ yield 1 + { yield 1; }; }, small);",
        "let result = after(1, ({ left = 1, right = 2 }, small));",
        "let result = after(return, ({ left = 1, right = 2 }, small));",
        "let result = after_choice(1, (none, small));",
    ] {
        assert_eq!(errors(declarations, body), [], "{body}");
    }

    let maybe = "let maybe: u8? = small;";

    assert_eq!(
        errors(declarations, &format!("{maybe} let result = both(number, maybe);")),
        [DiagnosticKind::CheckingIncompatibleExpressionType]
    );
}

#[test]
fn default_types_inside_blocks_rule_out_no_candidate() {
    let declarations = "
        struct Options { size: i32 = 1; }

        func one(pos value: Options) -> i32 { return 1; }
        func byte(pos value: u8) -> i32 { return 1; }
        func pairs<T>(pos value: [T; 2]) -> i32 with(disposable<T>()) { return 1; }
        overload choose = { one, byte, pairs }

        func byte_again(pos value: u8) -> i32 { return 1; }
        func flagged(pos value: bool) -> i32 { return 1; }
        overload choose_again = { byte_again, flagged }
    ";

    for call in [
        "choose(1 + { yield 1; })",
        "choose({ yield {}; })",
        "choose(if flag { yield {}; } else { yield {}; })",
        "choose(if flag { yield { size = 2 }; } else { yield {}; })",
        "choose(if flag { yield {}; } else { yield { size = 2 }; })",
        "choose(1 + { yield 1; })",
        "choose_again(1 + { yield 1; })",
    ] {
        assert_eq!(errors(declarations, &format!("let result = {call};")), [], "{call}");
    }
}

#[test]
fn an_operand_that_never_returns_leaves_a_number_its_default_type() {
    let declarations = "func both<T>(pos left: T, pos right: T) -> i32 with(disposable<T>()) { return 1; }";

    for argument in [
        "1 + return",
        "1 + { return; }",
        "1 + { yield return; }",
        "1 + if flag { yield 1; } else { yield return; }",
        "1 + if flag { yield 1; } else { yield panic(\"stop\"); }",
    ] {
        for call in [
            format!("both({argument}, small)"),
            format!("both(small, {argument})"),
        ] {
            assert_eq!(errors(declarations, &format!("let result = {call};")), [], "{call}");
        }
    }
}

#[test]
fn each_element_of_a_tuple_inside_another_value_decides_separately() {
    let declarations = "
        func after<T>(pos value: T, pos parts: (Pair, T)) -> i32 with(disposable<T>()) { return 1; }
        func list<T>(pos value: T, pos parts: [(Pair, T); 2]) -> i32 with(disposable<T>()) { return 1; }
        func lent<T>(pos value: T, pos parts: &(Pair, T)) -> i32 with(disposable<T>()) { return 1; }
        func owned<T>(pos value: T, pos parts: box (Pair, T)) -> i32 with(disposable<T>()) { return 1; }
    ";

    let pair = "({ left = 1, right = 2 }, small)";
    let number = "({ left = 1, right = 2 }, 1)";
    let typed = "(Pair { left = 1, right = 2 }, 1)";

    for call in [
        format!("after(1, {{ yield {pair}; }})"),
        format!("after(1, if flag {{ yield {number}; }} else {{ yield {pair}; }})"),
        format!("after(1, if flag {{ yield {typed}; }} else {{ yield {pair}; }})"),
        format!("after(1, if flag {{ yield return; }} else {{ yield {pair}; }})"),
        format!("list(1, [{typed}, {pair}])"),
        format!("list(1, [{pair}, {number}])"),
        format!("list(1, [{number}, {pair}])"),
        format!("lent(1, &{pair})"),
        format!("owned(1, box({pair}))"),
    ] {
        assert_eq!(errors(declarations, &format!("let result = {call};")), [], "{call}");
    }
}

#[test]
fn a_wrong_operation_on_numbers_has_one_error() {
    for value in [
        "1 + 1",
        "1 + { yield 1; }",
        "1 + if flag { yield 1; } else { yield 2; }",
        "{ yield 1 + { yield 1; }; }",
    ] {
        assert_eq!(
            errors("", &format!("let result: bool = {value};")),
            [DiagnosticKind::CheckingIncompatibleExpressionType],
            "{value}"
        );
    }
}

#[test]
fn an_operand_with_an_error_blames_no_other_argument() {
    let declarations = "func both<T>(pos left: T, pos right: T) -> i32 with(disposable<T>()) { return 1; }";

    for argument in ["1 + missing", "1 + { yield missing; }", "(1 + missing) * 2"] {
        let found = errors(declarations, &format!("let result = both({argument}, small);"));

        assert_eq!(found.len(), 1, "{argument}: {found:?}");
        assert_ne!(found, [DiagnosticKind::CheckingIncompatibleExpressionType], "{argument}");
    }
}

#[test]
fn a_call_with_an_error_blames_nothing_around_it() {
    let declarations = "func both<T>(pos left: T, pos right: T) -> i32 with(disposable<T>()) { return 1; }";

    for body in [
        "let result = both(1 + unchanged(missing), small);",
        "let result = both(unchanged(missing) + 1, small);",
        "let result = both(1 + { yield unchanged(missing); }, small);",
        "let result = both(unchanged(unchanged(missing)) * 2, small);",
        "let result = both(-unchanged(missing), small);",
        "let result = unchanged(unchanged(unchanged(missing)));",
        "let result = (1 + unchanged(missing)) == small;",
        "let result = both(1 + unchanged(none), small);",
    ] {
        let found = errors(declarations, body);

        assert_eq!(found.len(), 1, "{body}: {found:?}");
        assert_ne!(found, [DiagnosticKind::CheckingIncompatibleExpressionType], "{body}");
    }
}

#[test]
fn a_wrong_operand_is_the_only_error_of_its_operation() {
    let declarations = "func byte(pos value: u8) {}";

    for argument in [
        "1 + number",
        "1 + { yield number; }",
        "1 + if flag { yield 1; } else { yield number; }",
        "1 + if flag { yield 1; } else { yield true; }",
        "(1 + 2) * if flag { yield 1; } else { yield number; }",
        "small + (number + 1)",
        "~{ yield number; }",
        "{ yield 1 + { yield number; }; }",
    ] {
        assert_eq!(
            errors(declarations, &format!("byte({argument});")),
            [DiagnosticKind::CheckingIncompatibleExpressionType],
            "{argument}"
        );
    }
}

#[test]
fn an_operation_whose_operands_never_return_has_no_type() {
    let declarations = "func both<T>(pos left: T, pos right: T) -> i32 with(disposable<T>()) { return 1; }";

    for body in [
        "let result: u8 = ~return;",
        "let result: u8 = ~{ yield return; };",
        "let result: u8 = { return; } + { yield return; };",
        "let result: bool = { return; } == { yield return; };",
        "let result = both(~return, small);",
        "let result = both(small, ~{ yield return; });",
    ] {
        assert_eq!(
            errors(declarations, body),
            [DiagnosticKind::CheckingCannotInferExpressionType],
            "{body}"
        );
    }
}

#[test]
fn a_use_of_overlapping_implementations_adds_no_error() {
    let implementations = [
        "Holder(Sized) { func size() -> i32 { return 1; } }",
        "Holder(AnySized) { func size() -> i32? { return 1; } }",
        "Holder(Add<Holder>) { type Output = i32; func add(pos rhs: &Holder) -> i32 { return 1; } }",
        "Holder(ElementIndex<i32>) { type Output = i32; func index(pos selector: &i32) -> &i32 { return &self.number; } }",
        "Holder(ConvertTo<u16>) { consume func convert() -> u16 { return 1; } }",
        "Holder(Kinded) { type Kind = i32; }",
        "&Holder(Iterable) { type Element = i32; type Cursor = Numbers; consume func iterate() -> Numbers { return {}; } }",
    ];

    let implementations = implementations.iter().enumerate().fold(String::new(), |text, (index, body)| {
        format!("{text} impl First{index} = {body} impl Second{index} = {body}")
    });

    let declarations = format!(
        "
        struct Numbers {{}}
        impl NumbersIterator = Numbers(Iterator)
        {{
            type Element = i32;
            mut func next() -> i32? {{ return none; }}
        }}

        trait Sized {{ func size() -> i32; }}
        trait AnySized {{ func size() -> i32?; }}
        trait SureSized = AnySized {{ func size() -> i32; }}
        trait Kinded {{ type Kind; }}
        trait Described with(Self: Sized) {{ func describe() -> i32; }}

        struct Wrapper<T> {{ value: T; }}
        struct Boxed<T> with(T: Sized) {{ value: T; }}
        struct Kept {{ value: Holder(Kinded).Kind; }}

        {implementations}

        impl HolderDescribed = Holder(Described) {{ func describe() -> i32 {{ return 1; }} }}
        impl WrapperSized = Wrapper<T>(Sized) with(T: Sized) {{ func size() -> i32 {{ return 1; }} }}
        func kind<T>(pos value: &T) with(T: Kinded, T(Kinded).Kind == i32) {{}}
        func kind_of<T>(pos value: &T) -> T(Kinded).Kind with(T: Kinded) {{ panic(\"\"); }}
        func boxed(pos value: &Boxed<Wrapper<Holder>>) {{}}
        func wrapped(pos value: &Wrapper<Holder>) -> i32 {{ return measured(value); }}

        func measured<T>(pos value: &T) -> i32 with(T: Sized) {{ return value.size(); }}
        func numbered(pos value: i32) -> i32 {{ return value; }}
        func sure<T>(pos value: &T) -> i32 with(T: SureSized) {{ return 1; }}

        overload one_of = {{ measured, numbered, }}
        "
    );

    let overlaps = errors(&declarations, "");

    // Each overlap is an error of both implementations.
    assert_eq!(overlaps, [DiagnosticKind::CheckingOverlappingImplementation; 14]);

    for body in [
        "_ = measured(&holder);",
        "_ = measured<Holder>(&holder);",
        "_ = one_of(&holder);",
        "_ = sure(&holder);",
        "_ = holder.size();",
        "_ = (&holder).size();",
        "_ = holder(Sized).size();",
        "_ = holder.size() + number;",
        "_ = holder + holder;",
        "_ = (holder + holder) * number;",
        "let mut total: Holder = holder; total += holder;",
        "_ = holder[0];",
        "_ = holder as u16;",
        "let sized: &view Sized = &holder;",
        "{ holder.size(); }",
        "{ let size = holder.size(); }",
        "{ -holder[0]; }",
        "{ -(holder + holder); }",
        "{ if flag { yield { holder.size(); }; } number; }",
        "let double = { yield { yield holder.size(); }; };",
        "let size = match number { case 1 { yield holder.size(); } case _ { yield holder(Sized).size(); } };",
        "let first: Holder(Kinded).Kind = 1;",
        "kind(&holder);",
        "_ = measured(&Wrapper<Holder> { value = holder });",
        "_ = one_of(&Wrapper<Holder> { value = holder });",
        "let first: i32 = kind_of(&holder);",
        "_ = kind_of(&holder) + 1;",
        "_ = unchanged(holder + holder);",
        "_ = unchanged((holder + holder) * number);",
        "_ = unchanged(holder[0]);",
        "_ = unchanged(holder + holder) + unchanged(holder.size());",
        "_ = measured(&holder) + holder[holder.size()];",
        "let short: u16 = if flag { yield holder as u16; } else { yield 1; };",
        "for item in holder {}",
        "for item in holder { let double = item * number; }",
    ] {
        assert_eq!(errors(&declarations, body), overlaps, "{body}");
    }
}

/// The implementations overlap only under the constraint of the function, so nothing but the loop can have the error.
#[test]
fn a_loop_that_two_implementations_fit_is_ambiguous() {
    let source = "module app;

        trait Printable { func print() -> i32; }
        struct Wrapper<T> { value: T; }
        struct Numbers {}

        impl NumbersIterator = Numbers(Iterator) { type Element = i32; mut func next() -> i32? { return none; } }
        impl WrapperOfNumber = &Wrapper<i32>(Iterable)
        {
            type Element = i32;
            type Cursor = Numbers;
            consume func iterate() -> Numbers { return {}; }
        }
        impl WrapperOfPrintable = &Wrapper<T>(Iterable) with(T: Printable)
        {
            type Element = i32;
            type Cursor = Numbers;
            consume func iterate() -> Numbers { return {}; }
        }

        func loops(pos wrapper: Wrapper<i32>) with(i32: Printable) { for item in wrapper {} }";

    let kinds = source_errors(source).into_iter().map(|(kind, _)| kind).collect::<Vec<_>>();

    assert_eq!(kinds, [DiagnosticKind::CheckingAmbiguousCandidate]);
}
