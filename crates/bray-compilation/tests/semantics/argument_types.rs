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
