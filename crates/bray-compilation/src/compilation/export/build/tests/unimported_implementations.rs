use bray_diagnostics::{DiagnosticKind, DiagnosticNoteKind, SeverityKind};
use bray_messages::DiagnosticRenderer;

use super::fixtures::{compilation, execution_consumer};

const API: &str = r#"
    module api;

    trait Labels { func label() -> i32; }
    trait Converts<T> { func convert() -> T; }
    trait Limited<const LIMIT: i32> { func limit() -> i32; }
    trait Pairs<A, B> { func first() -> A?; }
    trait MaybeLabels { func maybe() -> i32?; }
    trait SureLabels = MaybeLabels { func maybe() -> i32; }
    trait Fails { func failing() -> Result<i32, i32>; }

    struct Widget { size: i32; }
    struct Plain {}
    struct Wrapper<T> { value: T; }

    impl WidgetLabels = Widget(Labels) { func label() -> i32 { return 1; } }
    impl WidgetMaybeLabels = Widget(MaybeLabels) { func maybe() -> i32? { return none; } }
    impl PlainMaybeLabels = Plain(MaybeLabels) { func maybe() -> i32 { return 1; } }
    impl WidgetLimited = Widget(Limited<N>) { func limit() -> i32 { return N; } }
    impl WidgetPairs = Widget(Pairs<Z, A>) { func first() -> Z? { return none; } }
    impl WidgetFails = Widget(Fails) { func failing() -> Result<i32, i32> { return Ok(1); } }
    impl WidgetConvertsToNumber = Widget(Converts<i32>) { func convert() -> i32 { return 1; } }
    impl WidgetConvertsToTruth = Widget(Converts<bool>) { func convert() -> bool { return true; } }

    overload Widget(Converts) = { WidgetConvertsToNumber, WidgetConvertsToTruth, }

    impl WrapperLabels = Wrapper<T>(Labels) with(T: Labels) { func label() -> i32 { return 1; } }

    impl WidgetElements = Widget(ElementIndex<i32>)
    {
        type Output = i32;

        func index(pos selector: &i32) -> &i32 { return &self.size; }
    }

    impl WidgetEquals = Widget(Equatable<Widget>) { func equals(pos rhs: &Widget) -> bool { return true; } }
    impl WidgetToTruth = Widget(ConvertTo<bool>) { consume func convert() -> bool { return true; } }

    struct Counter { mut left: i32; }

    impl WidgetCounts = &Widget(Iterable)
    {
        type Element = i32;
        type Cursor = Counter;

        consume func iterate() -> Counter { return { left = 3 }; }
    }

    func counter() -> Counter { return { left = 3 }; }

    impl CounterCounts = Counter(Iterator)
    {
        type Element = i32;

        mut func next() -> i32?
        {
            if self.left <= 0 { return none; }

            self.left -= 1;

            return self.left;
        }
    }

    func widget() -> Widget { return { size = 1 }; }
    func plain() -> Plain { return {}; }
"#;

/// What the tests name of [`API`]. A `using` for the whole module would bring in its implementations.
const NAMES: &str = "
    using example.package.api.Converts;
    using example.package.api.Fails;
    using example.package.api.Labels;
    using example.package.api.Limited;
    using example.package.api.Pairs;
    using example.package.api.SureLabels;
    using example.package.api.Widget;
    using example.package.api.Wrapper;
    using example.package.api.plain;
    using example.package.api.widget;
";

/// Checks the body of a function that uses [`API`] in another package, and returns its errors.
fn errors(usings: &str, body: &str) -> Vec<(DiagnosticKind, String)> {
    let provider = compilation(API);

    assert!(!provider.check_diagnostics().has_errors(), "{:?}", provider.check_diagnostics());

    let source = format!(
        "module app;
        {NAMES}
        {usings}
        func f() -> Result<i32, i32> {{ {body} return Ok(1); }}"
    );

    execution_consumer(&provider, &source)
        .check_diagnostics()
        .iter()
        .filter(|diagnostic| diagnostic.severity() == SeverityKind::Error)
        .map(|diagnostic| {
            let message = DiagnosticRenderer::english().render(diagnostic).message().to_owned();

            (diagnostic.kind(), message)
        })
        .collect()
}

#[test]
fn a_use_of_an_implementation_that_is_not_imported_names_it() {
    let uses = [
        (
            "_ = example.package.api.widget()(example.package.api.Labels).label();",
            "WidgetLabels",
        ),
        ("_ = example.package.api.widget().label();", "WidgetLabels"),
        (
            "let widget = example.package.api.widget(); _ = (&widget)(example.package.api.Labels).label();",
            "WidgetLabels",
        ),
        (
            "let widget = example.package.api.widget(); let labels: &view example.package.api.Labels = &widget;",
            "WidgetLabels",
        ),
        // The error says why the `try` around the call has no type.
        (
            "_ = try example.package.api.widget()(example.package.api.Fails).failing();",
            "WidgetFails",
        ),
        // Only one of the implementations gives the trait with this argument.
        (
            "_ = example.package.api.widget()(example.package.api.Converts<bool>).convert();",
            "WidgetConvertsToTruth",
        ),
        (
            "let widget = example.package.api.widget(); let element: i32 = widget[0];",
            "WidgetElements",
        ),
        (
            "let widget = example.package.api.widget(); _ = widget == example.package.api.widget();",
            "WidgetEquals",
        ),
        ("let truth: bool = example.package.api.widget() as bool;", "WidgetToTruth"),
    ];

    for (body, implementation) in uses {
        let name = format!("example.package.api.{implementation}");

        assert_eq!(
            errors("", body),
            [(
                DiagnosticKind::CheckingImplementationNotImported,
                format!("the implementation '{name}' for example.package.api.Widget is not imported")
            )],
            "{body}"
        );

        assert_eq!(errors(&format!("using {name};"), body), [], "{body}");
    }
}

/// Returns the errors of a function that calls the declarations of a program with a `Widget` or a `Plain`.
fn call_errors(declarations: &str, call: &str) -> Vec<(DiagnosticKind, String)> {
    errors(
        declarations,
        &format!("let widget = example.package.api.widget(); let plain = example.package.api.plain(); _ = {call};"),
    )
}

#[test]
fn a_call_names_the_implementation_that_its_constraint_lacks() {
    let declarations = "
        struct Tag {}

        impl Tag
        {
            func label_of<T>(pos value: &T) -> i32 with(T: example.package.api.Labels) { return value.label(); }
        }

        func labeled<T>(pos value: &T) -> i32 with(T: example.package.api.Labels) { return value.label(); }
        func tagged<T>(pos value: &T, pos tag: &Tag) -> i32 with(T: example.package.api.Labels) { return 1; }
        func numbered(pos value: i32) -> i32 { return value; }

        func named<T>(pos value: &T) -> i32 with(T: example.package.api.Labels) { return 1; }

        overload one_of = { labeled, numbered, }
        overload either = { tagged, named, }
    ";

    for call in [
        "labeled(&widget)",
        "Tag {}.label_of(&widget)",
        "labeled<example.package.api.Widget>(&widget)",
        "one_of(&widget)",
        "either(&widget)",
    ] {
        let found = call_errors(declarations, call);

        let [(DiagnosticKind::CheckingImplementationNotImported, message)] = found.as_slice() else {
            panic!("{call}: {found:?}");
        };

        assert!(message.contains("WidgetLabels"), "{call}: {message}");
    }
}

#[test]
fn a_call_that_an_import_does_not_help_with_names_no_implementation() {
    let declarations = "
        struct Tag {}

        trait Own { func own() -> i32; }

        impl Tag
        {
            mut func change<T>(pos value: &T) -> i32 with(T: example.package.api.Labels) { return 1; }
        }

        func labeled<T>(pos value: &T) -> i32 with(T: example.package.api.Labels) { return value.label(); }
        func tagged<T>(pos value: &T, pos tag: &Tag) -> i32 with(T: example.package.api.Labels) { return 1; }
        func numbered(pos value: i32) -> i32 { return value; }
        func whole<T>(pos value: &T) -> i32 with(T: example.package.api.Labels, integer<T>()) { return 1; }
        func owned<T>(pos value: &T) -> i32 with(T: example.package.api.Labels, T: Own) { return 1; }
        func large<T, const N: i32>(pos value: &T) -> i32 with(T: example.package.api.Labels, N > 5) { return 1; }
        func sure<T>(pos value: &T) -> i32 with(T: example.package.api.SureLabels) { return 1; }
        func other_element<T>(pos value: &T) -> i32
        with(T(ElementIndex<i32>).Output == bool, T: ElementIndex<i32>)
        {
            return 1;
        }
        func labeled_element<T>(pos value: &T) -> i32
        with(T: ElementIndex<i32>, T(ElementIndex<i32>).Output: example.package.api.Labels)
        {
            return 1;
        }

        overload mixed = { tagged, numbered, }
    ";

    for call in [
        "labeled(&plain)",
        "labeled(&missing)",
        "mixed(&widget)",
        "mixed(&widget, 1)",
        "tagged(&widget)",
        "labeled<example.package.api.Widget>(&widget, 2)",
        "labeled<example.package.api.Widget>(other = &widget)",
        "{ let tag: Tag = {}; yield tag.change(&widget); }",
        "whole(&widget)",
        "owned(&widget)",
        "large<example.package.api.Widget, 1>(&widget)",
        "sure(&widget)",
        "other_element(&widget)",
        "labeled_element(&widget)",
    ] {
        let found = call_errors(declarations, call);

        assert_eq!(found.len(), 1, "{call}: {found:?}");

        assert_ne!(
            found[0].0,
            DiagnosticKind::CheckingImplementationNotImported,
            "{call}: {found:?}"
        );
    }
}

#[test]
fn a_call_names_what_the_part_of_a_type_or_another_trait_lacks() {
    let declarations = "
        using example.package.api.WrapperLabels;

        trait Own { func own() -> i32; }

        func labeled<T>(pos value: &T) -> i32 with(T: example.package.api.Labels) { return 1; }
        func owned<T>(pos value: &T) -> i32 with(T: example.package.api.Labels, T: Own) { return 1; }
        func wrapped<T>(pos value: T) -> example.package.api.Wrapper<T> { return { value = value }; }
    ";

    for (call, kind, part) in [
        (
            "labeled(&wrapped(widget))",
            DiagnosticKind::CheckingImplementationNotImported,
            "WidgetLabels",
        ),
        ("labeled(&wrapped(plain))", DiagnosticKind::CheckingTypeLacksTrait, "api.Plain"),
        // An import gives the other trait, so this one is what the program lacks.
        ("owned(&widget)", DiagnosticKind::CheckingTypeLacksTrait, "app.Own"),
    ] {
        let found = call_errors(declarations, call);

        let [(found_kind, message)] = found.as_slice() else {
            panic!("{call}: {found:?}");
        };

        assert_eq!(*found_kind, kind, "{call}: {message}");
        assert!(message.contains(part), "{call}: {message}");
    }
}

#[test]
fn a_call_names_an_implementation_that_other_constraints_build_on() {
    let declarations = "
        func counted<T>(pos value: &T) -> i32
        with(
            T: ElementIndex<i32>,
            T(ElementIndex<i32>).Output == i32,
        )
        {
            return 1;
        }

        func sure<T>(pos value: &T) -> i32 with(T: example.package.api.SureLabels) { return 1; }
        func large<T, const N: i32>(pos value: &T) -> i32 with(T: example.package.api.Labels, N > 5) { return 1; }
    ";

    for (call, implementation) in [
        ("counted(&widget)", "WidgetElements"),
        ("sure(&plain)", "PlainMaybeLabels"),
        ("large<example.package.api.Widget, 6>(&widget)", "WidgetLabels"),
    ] {
        let found = call_errors(declarations, call);

        let [(DiagnosticKind::CheckingImplementationNotImported, message)] = found.as_slice() else {
            panic!("{call}: {found:?}");
        };

        assert!(message.contains(implementation), "{call}: {message}");
    }
}

#[test]
fn a_loop_names_each_implementation_that_is_not_imported() {
    let body = "let widget = example.package.api.widget(); for count in widget { _ = count; }";
    let iterable = "using example.package.api.WidgetCounts;";
    let iterator = "using example.package.api.CounterCounts;";

    let expected = |name: &str, ty: &str| {
        [(
            DiagnosticKind::CheckingImplementationNotImported,
            format!("the implementation 'example.package.api.{name}' for {ty} is not imported"),
        )]
    };

    assert_eq!(errors("", body), expected("WidgetCounts", "&example.package.api.Widget"));
    assert_eq!(errors(iterable, body), expected("CounterCounts", "example.package.api.Counter"));
    assert_eq!(errors(&format!("{iterable} {iterator}"), body), []);
}

#[test]
fn a_loop_over_an_iterator_names_its_implementation() {
    let imports = "using example.package.api.counter;";
    let body = "for count in example.package.api.counter() { _ = count; }";

    assert_eq!(
        errors(imports, body),
        [(
            DiagnosticKind::CheckingImplementationNotImported,
            String::from(
                "the implementation 'example.package.api.CounterCounts' for example.package.api.Counter is not imported"
            ),
        )]
    );

    let imports = format!("{imports} using example.package.api.CounterCounts;");

    assert_eq!(errors(&imports, body), []);
}

#[test]
fn a_loop_over_the_borrow_of_a_value_says_that_the_loop_borrows_it() {
    let provider = compilation(API);

    let consumer = execution_consumer(
        &provider,
        "module app;
        using example.package.api;
        func f() { let widget = example.package.api.widget(); let borrow = &widget; for count in borrow { _ = count; } }",
    );

    let diagnostics = consumer.check_diagnostics();

    bray_testing::assert_goal_state_diagnostic_kind(diagnostics, DiagnosticKind::CheckingUniterableSource);

    let notes = diagnostics
        .iter()
        .flat_map(|diagnostic| diagnostic.notes())
        .map(|note| note.kind())
        .collect::<Vec<_>>();

    assert_eq!(notes, [DiagnosticNoteKind::IterateOverBorrowedValue]);
}

#[test]
fn the_constraints_of_generic_code_count_for_an_implementation_that_is_not_imported() {
    let provider = compilation(API);

    for (constraints, expected) in [
        (
            " with(T: example.package.api.Labels)",
            [
                DiagnosticKind::CheckingImplementationNotImported,
                DiagnosticKind::CheckingImplementationNotImported,
            ],
        ),
        (
            "",
            [
                DiagnosticKind::CheckingMissingViewImplementation,
                DiagnosticKind::BindingUnresolvedName,
            ],
        ),
    ] {
        let source = format!(
            "module app;
            {NAMES}
            func f<T>(pos value: &example.package.api.Wrapper<T>){constraints} {{
                _ = value(example.package.api.Labels).label();
                _ = value.label();
            }}"
        );

        let consumer = execution_consumer(&provider, &source);

        let kinds = consumer
            .check_diagnostics()
            .iter()
            .filter(|diagnostic| diagnostic.severity() == SeverityKind::Error)
            .map(|diagnostic| diagnostic.kind())
            .collect::<Vec<_>>();

        assert_eq!(kinds, expected, "{constraints}");
    }
}

#[test]
fn an_implementation_that_an_import_does_not_help_with_is_not_named() {
    for receiver in [
        "example.package.api.plain()",
        // The implementation needs one for the value inside, which has none.
        "example.package.api.Wrapper<i32> { value = 1 }",
    ] {
        let kinds = |body: &str| errors("", body).into_iter().map(|(kind, _)| kind).collect::<Vec<_>>();

        assert_eq!(
            kinds(&format!(
                "let value = {receiver}; _ = value(example.package.api.Labels).label();"
            )),
            [DiagnosticKind::CheckingMissingViewImplementation],
            "{receiver}"
        );

        assert_eq!(
            kinds(&format!("let value = {receiver}; _ = value.label();")),
            [DiagnosticKind::BindingUnresolvedName],
            "{receiver}"
        );
    }
}

#[test]
fn an_implementation_that_is_not_imported_has_a_goal_state_diagnostic() {
    let provider = compilation(API);

    let consumer = execution_consumer(
        &provider,
        "module app; using example.package.api.widget; func f() { _ = example.package.api.widget().label(); }",
    );

    bray_testing::assert_goal_state_diagnostic_kind(
        consumer.check_diagnostics(),
        DiagnosticKind::CheckingImplementationNotImported,
    );
}

#[test]
fn a_parameter_of_an_imported_implementation_needs_an_argument() {
    let using = "using internal example.package.api.WidgetLimited;";

    assert_eq!(
        errors(using, "_ = example.package.api.widget().limit();"),
        [(
            DiagnosticKind::CheckingUndeterminedImplementationParameter,
            "this use of 'limit' doesn't determine 'N', a parameter of the selected implementation".to_owned()
        )]
    );

    assert_eq!(
        errors(
            using,
            "_ = example.package.api.widget()(example.package.api.Limited<3>).limit();"
        ),
        []
    );

    // The parameters keep their order, whatever their names are.
    assert_eq!(
        errors(
            "using internal example.package.api.WidgetPairs;",
            "let first: bool? = example.package.api.widget()(example.package.api.Pairs<bool, i32>).first();"
        ),
        []
    );
}

#[test]
fn a_package_adds_no_members_to_a_type_of_another_package() {
    let provider = compilation(API);

    let consumer = execution_consumer(
        &provider,
        "module app;
        using example.package.api;
        impl example.package.api.Widget { func length() -> i32 { return 1; } }
        impl WidgetLimits = example.package.api.Widget(Limits) { func most() -> i32 { return 1; } }
        trait Limits { func most() -> i32; }",
    );

    let errors = consumer
        .check_diagnostics()
        .iter()
        .filter(|diagnostic| diagnostic.severity() == SeverityKind::Error)
        .map(|diagnostic| DiagnosticRenderer::english().render(diagnostic).message().to_owned())
        .collect::<Vec<_>>();

    assert_eq!(errors, ["this package can't add members to 'example.package.api.Widget'"]);
}
