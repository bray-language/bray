//! Errors for values whose type differs from the type of their place, and for values that need one type and differ.

use bray_compilation::{Compilation, CompilationRequest, SelectedTarget};
use bray_diagnostics::{Diagnostic, DiagnosticKind, DiagnosticNoteKind, DiagnosticRelatedLocationKind};
use bray_messages::DiagnosticRenderer;
use bray_testing::assert_goal_state_diagnostic_kind;

use crate::core_library::core_library_dependency;
use crate::test_support::{compilation, package_identity, source_input};

const DECLARATIONS: &str = r#"
    module app;

    struct Holder { count: usize; flag: bool; }
    struct Pair<T> { value: T; }
    struct Grid<const N: usize> { value: u32; }

    union Choice { One(value: usize); Two(pos flag: bool); }

    trait Shown { func show(); }

    func flag() -> bool { return true; }
    func size() -> usize { return 1; }
    async func later() -> bool { return true; }
    func both<T>(pos left: T, pos right: T) with(disposable<T>()) {}
"#;

/// Checks the text that each error points at, and its message.
fn assert_messages(declarations: &str, expected: &[(&str, &str)]) {
    let source = format!("{DECLARATIONS}{declarations}");
    let compilation = compilation(&source);

    let mut errors = compilation
        .check_diagnostics()
        .errors()
        .map(|diagnostic| {
            let range = compilation
                .text_span(diagnostic.primary_span().expect("a source error has a span"))
                .range();

            (
                range.start(),
                range.slice_str(&source).expect("a span lies in its source").to_owned(),
                DiagnosticRenderer::english().render(diagnostic).message().to_owned(),
            )
        })
        .collect::<Vec<_>>();

    errors.sort();

    let errors = errors
        .iter()
        .map(|(_, text, message)| (text.as_str(), message.as_str()))
        .collect::<Vec<_>>();

    assert_eq!(errors, expected, "{declarations}");
}

#[test]
fn a_mismatch_names_the_type_of_the_place_and_of_the_value() {
    assert_messages(
        r#"
            static CURRENT: usize = true;

            struct Settings { limit: usize = flag(); }

            func local() { let value: usize = flag(); }
            func assigned() { let mut value = size(); value = flag(); }
            func returned() -> usize { return flag(); }
            func argument() { both<usize>(size(), flag()); }
            func field() { let holder = Holder { count = flag(), flag = flag() }; }
            func shorthand() { let pair: Pair<usize> = { value = flag() }; }
            func payload() { let choice: Choice = .One(value = flag()); }
            func element() { let items: [usize; 2] = [size(), flag()]; }
            func parts() { let pair: (usize, bool) = (flag(), size()); }
            func propagated(pos value: usize?) -> bool? { let part: bool = value?; return part; }
            func condition() { if size() {} }
            func nothing() { let value: unit = size(); }
        "#,
        &[
            ("true", "expected usize, but found bool"),
            ("flag()", "expected usize, but found bool"),
            ("flag()", "expected usize, but found bool"),
            ("flag()", "expected usize, but found bool"),
            ("flag()", "expected usize, but found bool"),
            ("flag()", "expected usize, but found bool"),
            ("flag()", "expected usize, but found bool"),
            ("flag()", "expected usize, but found bool"),
            ("flag()", "expected usize, but found bool"),
            ("flag()", "expected usize, but found bool"),
            ("flag()", "expected usize, but found bool"),
            ("size()", "expected bool, but found usize"),
            ("value?", "expected bool, but found usize"),
            ("size()", "expected bool, but found usize"),
            ("size()", "expected unit, but found usize"),
        ],
    );
}

#[test]
fn an_awaited_value_is_compared_with_its_place() {
    assert_messages(
        r#"
            async func local() { let value: usize = await later(); }
            async func returned() -> usize { return await later(); }
            func forgotten() { let value: usize = later(); }
        "#,
        &[
            ("await later()", "expected usize, but found bool"),
            ("await later()", "expected usize, but found bool"),
            ("later()", "expected usize, but found Future<bool>"),
        ],
    );
}

#[test]
fn compound_types_are_named_with_their_parts() {
    assert_messages(
        r#"
            func nullable(pos value: usize?) { let other: bool? = value; }
            func tuple(pos value: (bool, usize)) { let other: (bool, bool) = value; }
            func array(pos value: &[usize; 2]) { let other: &[usize; 3] = value; }
            func slice(pos value: &[usize]) { let other: [usize; 2] = value; }
            func constant(pos value: Grid<2>) { let other: Grid<3> = value; }
            func owned(pos value: box bool) { let other: box usize = value; }
            func shown(pos value: &Holder) { let other: &view Shown = value; }
            func generic<T>(pos value: &T) { let other: &usize = value; }
            func symbolic<const N: usize>(pos value: &Grid<N>) { let other: &Grid<4> = value; }
        "#,
        &[
            ("value", "expected bool?, but found usize?"),
            ("value", "expected (bool, bool), but found (bool, usize)"),
            ("value", "expected &[usize; 3], but found &[usize; 2]"),
            ("value", "expected [usize; 2], but found &[usize]"),
            ("value", "expected app.Grid<3>, but found app.Grid<2>"),
            ("value", "expected box usize, but found box bool"),
            ("value", "expected &view app.Shown, but found &app.Holder"),
            ("value", "expected &usize, but found &T"),
            ("value", "expected &app.Grid<4>, but found &app.Grid<N>"),
        ],
    );
}

#[test]
fn each_branch_is_compared_with_the_place_that_the_result_goes_to() {
    assert_messages(
        r#"
            func one() -> usize { return if flag() { yield size(); } else { yield false; }; }
            func every() { let value: usize = match size() { case 1 { yield flag(); } case _ { yield true; } }; }
            func nested() -> usize
            {
                return if flag() { yield if flag() { yield size(); } else { yield false; }; } else { yield size(); };
            }
        "#,
        &[
            ("false", "expected usize, but found bool"),
            ("flag()", "expected usize, but found bool"),
            ("true", "expected usize, but found bool"),
            ("false", "expected usize, but found bool"),
        ],
    );
}

#[test]
fn values_that_need_one_type_have_no_expected_type() {
    assert_messages(
        r#"
            func branches() { let value = if flag() { yield size(); } else { yield false; }; }
            func arms() { let value = match size() { case 1 { yield true; } case 2 { yield size(); } case _ { yield true; } }; }
            func breaks() { let value = loop { if flag() { break size(); } break true; }; }
            func elements() { let items = [size(), true, size(), false]; }
            func literals() { let items = [1, true]; }
            func bounds(pos small: i32) { let range = small..size(); }
        "#,
        &[
            ("false", "these values must have the same type, but found usize and bool"),
            ("size()", "these values must have the same type, but found bool and usize"),
            ("true", "these values must have the same type, but found usize and bool"),
            ("true", "these values must have the same type, but found usize and bool"),
            ("true", "these values must have the same type, but found i32 and bool"),
            ("size()", "these values must have the same type, but found i32 and usize"),
        ],
    );
}

#[test]
fn literals_take_the_type_of_the_other_elements() {
    assert_messages(
        r#"
            func after() { let items = [size(), 1]; let counts: [usize; 2] = items; }
            func before() { let items = [1, size()]; let counts: [usize; 2] = items; }
            func alone() { let items = [1, 2]; let counts: [i32; 2] = items; }
            func wrong() { let items = [size(), 1, true]; }
        "#,
        &[("true", "these values must have the same type, but found usize and bool")],
    );
}

#[test]
fn a_block_that_ends_with_a_generic_call_that_never_returns_has_no_value() {
    assert_messages(
        r#"
            func quit<T>(pos value: &T) -> never { panic("no value"); }
            func check() { let value = if flag() { yield size(); } else { quit(&1); }; let count: usize = value; }
        "#,
        &[],
    );
}

#[test]
fn a_mismatch_is_reported_once_for_the_expressions_around_it() {
    assert_messages(
        r#"
            func pick<T>(pos value: &T) {}
            func borrowed() { let value = &if flag() { yield size(); } else { yield true; }; }
            func grouped() { let value = (if flag() { yield size(); } else { yield true; }, 1); }
            func passed() { pick([1, true]); }
            func unnamed() { pick(nowhere); }
            func untyped() { pick(none); }
            func apply<T>(pos entry: func(pos value: T) -> bool, pos value: T) with(self_contained<T>(), disposable<T>()) {}
            func shown(pos value: &usize) -> bool { return true; }
            func rejected(pos value: &usize) { apply<&usize>(shown, value); }
        "#,
        &[
            ("true", "these values must have the same type, but found usize and bool"),
            ("true", "these values must have the same type, but found usize and bool"),
            ("true", "these values must have the same type, but found i32 and bool"),
            ("nowhere", "could not resolve 'nowhere'"),
            ("none", "cannot infer the type of this aggregate expression"),
            ("apply<&usize>(shown, value)", "&usize doesn't satisfy 'self_contained'"),
        ],
    );
}

#[test]
fn a_constant_names_the_type_that_it_declares() {
    let source = format!("{DECLARATIONS}const LIMIT: usize = true;");
    let compilation = compilation(&source);

    let mismatch = compilation
        .check_diagnostics()
        .errors()
        .find(|diagnostic| diagnostic.kind() == DiagnosticKind::CheckingIncompatibleExpressionType)
        .expect("the constant has a value of another type");

    assert_eq!(
        DiagnosticRenderer::english().render(mismatch).message(),
        "expected usize, but found bool"
    );
}

#[test]
fn different_values_point_at_the_first_one_and_explain_blocks_without_a_value() {
    let source = format!("{DECLARATIONS}func check() {{ let value = if flag() {{ yield size(); }} else {{}}; }}");
    let compilation = compilation(&source);
    let diagnostics = compilation.check_diagnostics();

    assert_goal_state_diagnostic_kind(diagnostics, DiagnosticKind::CheckingDifferentValueTypes);

    let [diagnostic] = diagnostics.errors().collect::<Vec<_>>()[..] else {
        panic!("the branches have one mismatch: {diagnostics:#?}");
    };

    let text = |span: bray_source::SourceSpan| {
        compilation
            .text_span(span)
            .range()
            .slice_str(&source)
            .expect("a span lies in its source")
    };

    assert_eq!(diagnostic.primary_span().map(text), Some("{}"));

    let [related] = diagnostic.related_locations() else {
        panic!("the first value is a related location: {diagnostic:#?}");
    };

    assert_eq!(related.kind(), DiagnosticRelatedLocationKind::FirstValue);
    assert_eq!(text(related.span()), "size()");

    let notes = diagnostic.notes().iter().map(|note| note.kind()).collect::<Vec<_>>();

    assert_eq!(notes, [DiagnosticNoteKind::BlockEndGivesUnit]);
}

#[test]
fn a_function_that_only_promises_more_than_its_place_can_be_converted() {
    for (lambda, expected) in [
        (
            "lambda(pos value: &mut Holder) writes() {}",
            &[DiagnosticNoteKind::ConvertCallableContract][..],
        ),
        ("lambda(pos value: &Holder) writes() {}", &[]),
    ] {
        let compilation = compilation(&format!(
            "{DECLARATIONS}func check() {{ let own = {lambda}; let shown: func(pos value: &mut Holder) = own; }}"
        ));

        let [diagnostic] = compilation.check_diagnostics().errors().collect::<Vec<_>>()[..] else {
            panic!("the function has the wrong type: {:#?}", compilation.check_diagnostics());
        };

        let notes = diagnostic.notes().iter().map(|note| note.kind()).collect::<Vec<_>>();

        assert_eq!(notes, expected, "{lambda}");
    }
}

#[test]
fn a_function_type_that_differs_only_in_its_clauses_is_explained() {
    for (clauses, expected) in [
        ("writes(value)", "writes()"),
        ("requires(value.count > 5)", ""),
        ("", "ensures(value.count > 5)"),
    ] {
        for (declaration, value) in [
            (
                format!("func change(pos value: &mut Holder) {clauses} {{}}"),
                "change".to_owned(),
            ),
            (String::new(), format!("lambda(pos value: &mut Holder) {clauses} {{}}")),
        ] {
            let compilation = compilation(&format!(
                "{DECLARATIONS}{declaration} func check() {{ let own: func(pos value: &mut Holder) {expected} = {value}; }}"
            ));

            let mismatch = compilation
                .check_diagnostics()
                .by_kind(DiagnosticKind::CheckingIncompatibleExpressionType)
                .next()
                .unwrap_or_else(|| panic!("{value} breaks {expected}: {:#?}", compilation.check_diagnostics()));

            let notes = mismatch.notes().iter().map(|note| note.kind()).collect::<Vec<_>>();

            assert_eq!(notes, [DiagnosticNoteKind::KeepCallableTypeClauses], "{value}, {expected}");
        }
    }
}

#[test]
fn a_question_mark_inside_a_box_or_a_borrow_does_not_make_the_whole_type_nullable() {
    for (ty, suggestion) in [
        ("box usize?", "(box usize)?"),
        ("&usize?", "(&usize)?"),
        ("box usize", "(box usize)?"),
    ] {
        let compilation = compilation(&format!("module app; func missing() -> {ty} {{ return none; }}"));
        let diagnostics = compilation.check_diagnostics();
        let diagnostic = diagnostics.errors().next().expect("the function has an error");
        let rendered = DiagnosticRenderer::english().render(diagnostic);

        assert!(
            rendered
                .notes()
                .iter()
                .any(|note| note.message().contains(&format!("Write {suggestion} as the type"))),
            "{rendered:?}"
        );
    }
}

#[test]
fn none_needs_a_place_whose_type_can_be_absent() {
    assert_messages(
        r#"
            func returned() -> usize { return none; }

            func local(pos flag: bool, pos place: &mut usize)
            {
                let count: usize = none;
                let borrowed: &usize = none;
                let chosen: usize = if flag { yield none; } else { yield none; };
                let pair: (usize, usize) = (1, none);
                let list: [bool; 2] = [true, none];
                let holder = Holder { count = none, flag = true };

                place.* = none;
                takes(none);
            }

            func takes(pos count: usize) {}

            func generic<T>() -> T { return none; }
        "#,
        &[
            ("none", "a value of type usize can't be `none`"),
            ("none", "a value of type usize can't be `none`"),
            ("none", "a value of type &usize can't be `none`"),
            ("none", "a value of type usize can't be `none`"),
            ("none", "a value of type usize can't be `none`"),
            ("none", "a value of type usize can't be `none`"),
            ("none", "a value of type bool can't be `none`"),
            ("none", "a value of type usize can't be `none`"),
            ("none", "a value of type usize can't be `none`"),
            ("none", "a value of type usize can't be `none`"),
            ("none", "a value of type T can't be `none`"),
        ],
    );
}

#[test]
fn the_error_about_none_says_which_type_can_be_absent() {
    let compilation = compilation("module app; func run() { let count: &usize = none; }");
    let diagnostics = compilation.check_diagnostics();

    assert_goal_state_diagnostic_kind(diagnostics, DiagnosticKind::CheckingAbsentValueWithoutNullableType);

    let error = diagnostics.errors().next().expect("the program has an error");
    let rendered = DiagnosticRenderer::english().render(error);

    assert_eq!(
        rendered.notes()[0].message(),
        "Only a type with `?` can be `none`. Write (&usize)? as the type when the value can be missing."
    );
}

#[test]
fn none_adds_no_error_when_the_type_of_its_place_has_one() {
    let compilation = compilation("module app; func run() { let count: Missing = none; }");
    let errors = compilation.check_diagnostics().errors().map(|error| error.kind());

    assert_eq!(Vec::from_iter(errors), [DiagnosticKind::BindingUnresolvedName]);
}

/// The help shows an expression that the compiler then accepts.
#[test]
fn a_missing_borrow_or_target_is_shown_in_the_help() {
    let declarations = r#"
        module app;

        @parts(Copyable) struct Point { x: usize; }
        struct Holder { mut point: Point; }

        func made() -> Holder { return Holder { point = Point { x = 1 } }; }
        func hold(pos holder: &Holder) {}
        func change(pos holder: &mut Holder) {}
        func take(pos point: Point) {}
        func count(pos items: &[usize]) {}
        func show<T>(pos value: &T) {}
        func show_items<T>(pos items: &[T]) {}
        func either_point(pos point: &Point) {}
        func either_holder(pos holder: &Holder) {}
        overload either = { either_point, either_holder }

        impl Holder(Equatable<Holder>)
        {
            func equals(pos rhs: &Holder) -> bool { return self.point.x == rhs.point.x; }
        }

        impl Point(Add<Point>)
        {
            type Output = Point;
            func add(pos rhs: &Point) -> Point { return { x = self.x + rhs.x }; }
        }
    "#;

    for (statement, value, suggestion) in [
        ("let other: &Holder = VALUE;", "holder", "&holder"),
        ("hold(VALUE);", "holder", "&holder"),
        ("hold(VALUE);", "made()", "&made()"),
        ("hold(VALUE);", "boxed", "&boxed.*"),
        ("change(VALUE);", "holder", "&mut holder"),
        ("change(VALUE);", "boxed", "&mut boxed.*"),
        ("take(VALUE);", "borrowed", "borrowed.*"),
        ("let other: Point = VALUE;", "borrowed", "borrowed.*"),
        ("count(VALUE);", "numbers", "&numbers[..]"),
        ("show(VALUE);", "holder.point", "&holder.point"),
        ("show(VALUE);", "numbers[0]", "&numbers[0]"),
        ("show_items(VALUE);", "numbers", "&numbers[..]"),
        ("count(VALUE);", "numbers[1..]", "&numbers[1..]"),
        ("either(VALUE);", "holder", "&holder"),
        ("_ = VALUE == holder;", "lent", "lent.*"),
        ("_ = holder == VALUE;", "lent", "lent.*"),
        ("_ = holder.point + VALUE;", "borrowed", "borrowed.*"),
        ("_ = VALUE + VALUE;", "borrowed", "borrowed.*"),
    ] {
        let source = |value: &str| {
            format!(
                "{declarations}
                func test(pos borrowed: &Point, pos lent: &Holder)
                {{
                    let numbers: [usize; 2] = [1, 2];
                    let mut holder = made();
                    let mut boxed: box Holder = box(made());
                    {}
                }}",
                statement.replace("VALUE", value)
            )
        };

        let wrong = compilation(&source(value));
        let diagnostics = wrong.check_diagnostics();
        let errors = diagnostics.errors().collect::<Vec<_>>();

        let [error] = errors.as_slice() else {
            panic!("{statement} with {value} must have one error: {errors:?}");
        };

        let rendered = DiagnosticRenderer::english().render(error);

        assert!(
            rendered
                .notes()
                .iter()
                .any(|note| note.message().starts_with(&format!("Write `{suggestion}` to "))),
            "{statement} with {value}: {rendered:?}"
        );

        let corrected = compilation(&source(suggestion));

        assert!(
            !corrected.check_diagnostics().has_errors(),
            "{statement} with {suggestion}: {:?}",
            corrected.check_diagnostics()
        );
    }
}

#[test]
fn no_borrow_is_suggested_where_it_does_not_help() {
    for source in [
        // The value would leave its owner.
        "module app; struct Owned { value: box bool; } func take(pos value: &Owned) -> Owned { return value; }",
        "module app; func other(pos value: usize) -> &bool { return value; }",
        // The help would need parentheses.
        "module app; func sum(pos left: usize, pos right: usize) -> &usize { return left + right; }",
    ] {
        let compilation = compilation(source);
        let diagnostics = compilation.check_diagnostics();
        let error = diagnostics.errors().next().expect("the function has an error");

        assert_eq!(error.kind(), DiagnosticKind::CheckingIncompatibleExpressionType, "{source}");
        assert!(error.notes().is_empty(), "{source}: {error:?}");
    }
}

/// The help shows a conversion that the compiler then accepts, or says which functions change a number that may not fit.
#[test]
fn a_number_of_another_type_gets_the_conversion_that_fits() {
    for (statement, wrong, conversion) in [
        ("let other: i64 = VALUE;", "small", Some("small as i64")),
        ("let other: i64? = VALUE;", "small", Some("small as i64")),
        ("let other: r64 = VALUE;", "small", Some("small as r64")),
        ("let other: i64 = -VALUE;", "small", Some("small as i64")),
        ("let other: [i64; 2] = [VALUE, 2];", "small", Some("small as i64")),
        ("let other = [large, VALUE];", "small", Some("small as i64")),
        ("let other = [VALUE, large];", "small", Some("small as i64")),
        ("take(VALUE);", "small", Some("small as i64")),
        ("take(VALUE);", "count()", Some("count() as i64")),
        ("_ = large + VALUE;", "small", Some("small as i64")),
        // The left operand decides the type, so the hint is about it.
        ("_ = VALUE + large;", "small", Some("small as i64")),
        ("_ = VALUE < large;", "small", Some("small as i64")),
        ("let other: i32 = VALUE;", "large", None),
        ("let other: u32 = VALUE;", "small", None),
        ("_ = small + VALUE;", "size", None),
        ("_ = small << VALUE;", "large", None),
        ("let mut total = small; total += VALUE;", "large", None),
    ] {
        let source = |value: &str| {
            format!(
                "module app;

                func count() -> u16 {{ return 1; }}
                func take(pos value: i64) {{}}

                func test(pos small: i32, pos large: i64, pos size: usize)
                {{
                    {}
                }}",
                statement.replace("VALUE", value)
            )
        };

        let checked = compilation(&source(wrong));
        let diagnostics = checked.check_diagnostics();
        let errors = diagnostics.errors().collect::<Vec<_>>();

        let [error] = errors.as_slice() else {
            panic!("{statement} with {wrong} must have one error: {errors:?}");
        };

        let rendered = DiagnosticRenderer::english().render(error);

        let [note] = rendered.notes() else {
            panic!("{statement} with {wrong} must have one help: {rendered:?}");
        };

        let Some(conversion) = conversion else {
            assert_eq!(error.notes()[0].kind(), DiagnosticNoteKind::ConvertNumberByRule, "{statement}");

            continue;
        };

        assert!(
            note.message().starts_with(&format!("Write `{conversion}`. ")),
            "{statement} with {wrong}: {note:?}"
        );

        let corrected = compilation(&source(conversion));

        assert!(
            !corrected.check_diagnostics().has_errors(),
            "{statement} with {conversion}: {:?}",
            corrected.check_diagnostics()
        );
    }
}

#[test]
fn a_local_without_a_number_type_gets_the_type_that_its_use_needs() {
    for (body, number, suggestion) in [
        ("let at = NUMBER; _ = table[at];", "0", "0 as usize"),
        (
            "let mut at = NUMBER; while at < 8 { table[at] = 1; at += 1; }",
            "0",
            "0 as usize",
        ),
        ("for at in NUMBER..8 { table[at] = 1; }", "0", "0 as usize"),
        ("let total = NUMBER; _ = large + total;", "1", "1 as i64"),
        ("let total = NUMBER; _ = total + large;", "1", "1 as i64"),
    ] {
        let source = |number: &str| {
            format!(
                "module app; func test(pos table: &mut [i32; 8], pos large: i64) {{ {} }}",
                body.replace("NUMBER", number)
            )
        };

        let checked = compilation(&source(number));
        let diagnostics = checked.check_diagnostics();

        let error = diagnostics
            .errors()
            .next()
            .unwrap_or_else(|| panic!("{body} must have an error"));

        let rendered = DiagnosticRenderer::english().render(error);

        let [note] = rendered.notes() else {
            panic!("{body} must have one help: {rendered:?}");
        };

        assert!(
            note.message().starts_with(&format!("Write `{suggestion}` where '")),
            "{body}: {note:?}"
        );

        let corrected = compilation(&source(suggestion));

        assert!(
            !corrected.check_diagnostics().has_errors(),
            "{body} with {suggestion}: {:?}",
            corrected.check_diagnostics()
        );
    }
}

#[test]
fn a_local_with_a_number_type_gets_no_other_one() {
    for body in [
        "let at: i32 = 0; _ = table[at];",
        "let at = small; _ = table[at];",
        "for at in 0..small { _ = table[at]; }",
    ] {
        let checked = compilation(&format!(
            "module app; func test(pos table: &mut [i32; 8], pos small: i32) {{ {body} }}"
        ));

        let diagnostics = checked.check_diagnostics();

        let error = diagnostics
            .errors()
            .next()
            .unwrap_or_else(|| panic!("{body} must have an error"));

        assert_eq!(error.notes()[0].kind(), DiagnosticNoteKind::ConvertNumberByRule, "{body}");
    }
}

#[test]
fn a_number_with_a_type_suffix_is_one_error() {
    let compilation = compilation("module app; func size() -> u32 { let first = 2u32 + 1; return 1; }");
    let diagnostics = compilation.check_diagnostics();
    let kinds = diagnostics.errors().map(Diagnostic::kind).collect::<Vec<_>>();

    assert_eq!(kinds, [DiagnosticKind::LexicalInvalidNumericSuffix]);
}

#[test]
fn a_value_that_needs_another_form_gets_a_help_that_compiles() {
    for (signature, value, corrected, help) in [
        (
            "func test(pos count: usize?) -> usize",
            "return count;",
            "if let ?present = count { return present; } return 0;",
            "The value can be absent.",
        ),
        (
            "func test(pos count: (&usize)?) -> usize",
            "return count;",
            "if let ?present = count { return present.*; } return 0;",
            "The value can be absent.",
        ),
        (
            "struct Counter { mut count: usize; mut func next() { self.count += 1; } } func test(pos counter: Counter)",
            "counter.next();",
            "let mut own = counter; own.next();",
            "Declare the binding, parameter or method with `mut`",
        ),
        (
            "func test() -> string",
            "return size().to_string();",
            "return f\"{size()}\".to_string();",
            "Put the value into a template literal",
        ),
        (
            "func test(pos count: Result<usize, string>) -> Result<bool, string>",
            "let value: usize = count; return Ok(value == 1);",
            "let value: usize = try count; return Ok(value == 1);",
            "The value can be an error.",
        ),
        (
            "async func test() -> usize",
            "let value: bool = later(); return 1;",
            "let value: bool = await later(); _ = value; return 1;",
            "Write `await` before the call",
        ),
        (
            "func test() -> Result<usize, string>",
            "return size();",
            "return Ok(size());",
            "Write `Ok(value)` for a success",
        ),
        (
            "func test(pos problem: string) -> Result<usize, string>",
            "return problem;",
            "return Error(problem);",
            "Write `Ok(value)` for a success",
        ),
        (
            "func test() -> string",
            "return size();",
            "return f\"{size()}\".to_string();",
            "Put the value into a template literal",
        ),
        (
            "func test() -> string",
            "return 'a';",
            "return f\"{'a'}\".to_string();",
            "Put the value into a template literal",
        ),
        (
            "func test() -> bool",
            "return size();",
            "return size() != 0;",
            "A number is neither true nor false.",
        ),
        (
            "func test()",
            "return size();",
            "_ = size();",
            "Only a function with a result type returns a value.",
        ),
    ] {
        // A template literal needs the package `core`.
        let check = |body: &str| {
            let source = source_input(&format!("{DECLARATIONS}{signature} {{ {body} }}"), 0);

            let request = CompilationRequest::new(package_identity(), vec![source])
                .with_dependency_interfaces([core_library_dependency(&SelectedTarget::baseline())]);

            Compilation::load(request)
        };

        let wrong = check(value);

        let errors = wrong
            .check_diagnostics()
            .errors()
            .map(|error| DiagnosticRenderer::english().render(error))
            .collect::<Vec<_>>();

        let [error] = errors.as_slice() else {
            panic!("{signature} {value} must have one error: {errors:#?}");
        };

        let Some(note) = error.notes().last() else {
            panic!("{signature} {value} must have a help: {error:#?}");
        };

        assert!(note.message().starts_with(help), "{signature} {value}: {note:?}");

        let corrected = check(corrected);

        assert!(
            !corrected.check_diagnostics().has_errors(),
            "{signature}: {:?}",
            corrected.check_diagnostics()
        );
    }
}
