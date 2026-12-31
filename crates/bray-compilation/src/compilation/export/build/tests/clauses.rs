use bray_diagnostics::{DiagnosticKind, SeverityKind};

use super::fixtures::{assert_execution_consumer_checks, compilation, execution_consumer};

const LIMITS: &str = r#"
    module api;

    trait Limit
    {
        predicate fits(value: u32);

        predicate fits_twice(value: u32) = value < 1000 && fits(value * 2);
    }

    struct Small {}

    impl SmallLimit = Small(Limit)
    {
        predicate fits(value: u32) = value < 10;
    }

    func need<T>(pos value: u32)
        with(T: Limit)
        requires(T(Limit).fits(value))
    {
    }

    func need_twice<T>(pos value: u32)
        with(T: Limit)
        requires(T(Limit).fits_twice(value))
    {
    }
"#;

#[test]
fn a_clause_of_another_package_can_name_a_slice() {
    assert_execution_consumer_checks(
        r#"
            module api;

            func need_second(pos values: &[u32])
                requires(values.length() >= 2 && values[1..2][0] == 7)
            {
            }
        "#,
        r#"
            module app;

            using example.package.api;

            func slice(pos values: &[u32])
                requires(values.length() >= 2 && values[1] == 7)
            {
                example.package.api.need_second(values);
            }
        "#,
    );
}

#[test]
fn a_clause_of_another_package_can_omit_an_argument() {
    assert_execution_consumer_checks(
        r#"
            module api;

            const func is_below(pos value: u32, limit: u32 = 10) -> bool
                executes(pure, total)
            {
                return value < limit;
            }

            func need_below(pos value: u32)
                requires(is_below(value))
            {
            }
        "#,
        r#"
            module app;

            using example.package.api;

            func compare(pos value: u32)
            {
                if value < 10
                {
                    example.package.api.need_below(value);
                }
            }

            func own_clause(pos value: u32)
                requires(example.package.api.is_below(value))
                ensures(value < 10)
            {
                example.package.api.need_below(value);
            }
        "#,
    );
}

#[test]
fn a_clause_of_another_package_can_name_a_trait_predicate_on_a_type() {
    assert_execution_consumer_checks(
        LIMITS,
        r#"
            module app;

            using example.package.api;
            using example.package.api.SmallLimit;

            struct Large {}

            impl LargeLimit = Large(example.package.api.Limit)
            {
                predicate fits(value: u32) = value < 100;
            }

            func known()
            {
                example.package.api.need<example.package.api.Small>(9);
                example.package.api.need<Large>(99);
                example.package.api.need_twice<example.package.api.Small>(4);
                example.package.api.need_twice<Large>(49);
            }

            func pass<T>(pos value: u32)
                with(T: example.package.api.Limit)
                requires(T(example.package.api.Limit).fits(value))
            {
                example.package.api.need<T>(value);
            }
        "#,
    );

    let provider = compilation(LIMITS);

    let consumer = execution_consumer(
        &provider,
        r#"
            module app;

            using example.package.api;
            using example.package.api.SmallLimit;

            func unknown() { example.package.api.need<example.package.api.Small>(10); }
        "#,
    );

    let diagnostics = consumer.check_diagnostics();

    assert_eq!(
        diagnostics.iter().map(|diagnostic| diagnostic.kind()).collect::<Vec<_>>(),
        [DiagnosticKind::CheckingRequirementNotProven],
    );
}

#[test]
fn a_caller_knows_the_storage_that_another_package_promises() {
    assert_execution_consumer_checks(
        r#"
            module api;

            struct Machine { mut state: u32; }

            func state_of(pos machine: &Machine) -> &u32
                ensures(same(result.*, machine.state))
            {
                return &machine.state;
            }

            func need_state(pos machine: &Machine, pos state: &u32)
                requires(same(state.*, machine.state))
            {
            }
        "#,
        r#"
            module app;

            using example.package.api;

            func pass(pos machine: &example.package.api.Machine)
            {
                let state = example.package.api.state_of(machine);

                example.package.api.need_state(machine, state);
                example.package.api.need_state(machine, &machine.state);
            }
        "#,
    );
}

#[test]
fn a_caller_shows_the_isolation_that_another_package_requires() {
    assert_execution_consumer_checks(
        r#"
            module api;

            struct Slot { item: &u32; }

            func apart(pos item: &u32, pos slot: &Slot)
                requires(isolated(storage = item.*, from = slot))
            {
            }
        "#,
        r#"
            module app;

            using example.package.api;

            func own(pos slot: &example.package.api.Slot)
            {
                let item: u32 = 1;

                example.package.api.apart(&item, slot);
            }

            func pass(pos item: &u32, pos slot: &example.package.api.Slot)
                requires(isolated(storage = item.*, from = slot))
            {
                example.package.api.apart(item, slot);
            }
        "#,
    );
}

#[test]
fn a_clause_of_another_package_can_name_a_generic_static() {
    let library = r#"
        module api;

        using core.atomic;

        static COUNT<const N: usize>: core.atomic.Atomic<usize> = core.atomic.initialize<usize>(N);
        static TYPED<T>: core.atomic.Atomic<usize> = core.atomic.initialize<usize>(0);

        const THREE: usize = 3;

        func count<const N: usize>()
            writes(COUNT<N>)
        {
            core.atomic.store<usize, 0>(&COUNT<N>, 1);
        }

        func count_three()
            writes(COUNT<THREE>)
        {
            count<3>();
        }

        trait Runner
        {
            func run()
                writes(TYPED<Self>);
        }
    "#;

    let consumer = |written: &str| {
        format!(
            r#"
                module app;

                using core.atomic;
                using example.package.api;

                struct Marker {{}}

                impl Marker(example.package.api.Runner)
                {{
                    func run()
                    {{
                        core.atomic.store<usize, 0>(&example.package.api.TYPED<Marker>, 1);
                    }}
                }}

                func caller(pos marker: &Marker)
                    writes(example.package.api.COUNT<3>, example.package.api.TYPED<{written}>)
                {{
                    example.package.api.count<3>();
                    example.package.api.count_three();

                    marker.run();
                }}
            "#
        )
    };

    assert_execution_consumer_checks(library, &consumer("Marker"));

    let wrong = execution_consumer(&compilation(library), &consumer("i32"));

    assert_eq!(
        wrong
            .check_diagnostics()
            .iter()
            .map(|diagnostic| diagnostic.kind())
            .collect::<Vec<_>>(),
        [DiagnosticKind::CheckingWriteSetExceeded]
    );
}

/// The consumer reads which statics a result leads to from the declaration, and for a default value from the interface.
#[test]
fn a_consumer_knows_which_statics_of_another_package_a_result_leads_to() {
    let library = r#"
        module api;

        using core.atomic;

        static COUNT: core.atomic.Atomic<usize> = core.atomic.initialize<usize>(0);
        internal static HIDDEN: core.atomic.Atomic<usize> = core.atomic.initialize<usize>(0);

        func count() -> &core.atomic.Atomic<usize>
            borrows(&COUNT)
            writes()
        {
            return &COUNT;
        }

        func change(pos count: &core.atomic.Atomic<usize> = &HIDDEN)
            writes(count)
        {
            core.atomic.store<usize, 0>(count, 1);
        }

        func every() writes(static) {}
        func anything() {}
    "#;

    let provider = compilation(library);

    for (declaration, error) in [
        (
            "func result() -> &core.atomic.Atomic<usize> { return api.count(); }",
            Some(DiagnosticKind::CheckingUnnamedStaticInResult),
        ),
        (
            "func result() -> &core.atomic.Atomic<usize> borrows(&api.COUNT) { return api.count(); }",
            None,
        ),
        (
            "func caller() writes() { api.change(api.count()); }",
            Some(DiagnosticKind::CheckingWriteSetExceeded),
        ),
        ("func caller() writes(api.COUNT) { api.change(api.count()); }", None),
        (
            "func caller() writes(api.COUNT) { api.change(); }",
            Some(DiagnosticKind::CheckingWriteSetExceeded),
        ),
        ("func caller() writes(static) { api.change(); }", None),
        (
            "func caller() writes(static) { api.anything(); }",
            Some(DiagnosticKind::CheckingWriteSetExceeded),
        ),
        (
            "func caller() writes(api.COUNT) { api.every(); }",
            Some(DiagnosticKind::CheckingWriteSetExceeded),
        ),
        ("func caller() writes(static) { api.every(); }", None),
        ("func caller() writes(static, external) { api.anything(); }", None),
        ("func caller() { api.change(); }", None),
    ] {
        let declaration = declaration.replace("api.", "example.package.api.");

        let consumer = execution_consumer(
            &provider,
            &format!("module app; using core.atomic; using example.package.api; {declaration}"),
        );

        let errors = consumer
            .check_diagnostics()
            .iter()
            .filter(|diagnostic| diagnostic.severity() == SeverityKind::Error)
            .map(|diagnostic| diagnostic.kind())
            .collect::<Vec<_>>();

        assert_eq!(errors, error.into_iter().collect::<Vec<_>>(), "{declaration}");
    }
}

#[test]
fn an_implementation_of_a_trait_of_another_package_changes_only_the_elements_that_the_trait_names() {
    let provider = compilation(
        r#"
            module api;

            trait Change { mut func change(pos items: &mut [i64; 4]) writes(self, items[0..2]); }
        "#,
    );

    for (element, expected) in [
        ("1", None),
        ("2", Some(DiagnosticKind::CheckingWriteSetExceeded)),
    ] {
        let consumer = execution_consumer(
            &provider,
            &format!(
                r#"
                    module app;

                    using example.package.api;

                    struct Changer {{ mut count: i64; }}

                    impl ChangerChange = Changer(example.package.api.Change)
                    {{
                        mut func change(pos items: &mut [i64; 4]) writes(self, items[{element}])
                        {{
                            items[{element}] = 1;
                        }}
                    }}
                "#
            ),
        );

        let errors = consumer
            .check_diagnostics()
            .iter()
            .filter(|diagnostic| diagnostic.severity() == SeverityKind::Error)
            .map(|diagnostic| diagnostic.kind())
            .collect::<Vec<_>>();

        assert_eq!(errors, Vec::from_iter(expected), "{element}");
    }
}

#[test]
fn a_result_keeps_only_the_stored_borrows_that_another_package_names() {
    let provider = compilation(
        r#"
            module api;

            struct Item { mut value: i64; }
            struct Pair { mut first: &Item; mut second: &Item; }

            func first(pos pair: &Pair) -> &Item borrows(pair.first) { return pair.first; }

            trait Choice { func choose(pos pair: &Pair) -> &Item borrows(pair.first); }
        "#,
    );

    for (kept, is_valid) in [("first", true), ("second", false)] {
        for body in [
            format!("func kept(pos pair: &api.Pair) -> &api.Item borrows(pair.{kept}) {{ return api.first(pair); }}"),
            format!(
                "struct Chooser {{ count: i64; }}
                impl Chooser(api.Choice) {{ func choose(pos pair: &api.Pair) -> &api.Item {{ return pair.{kept}; }} }}"
            ),
        ] {
            let body = body.replace("api.", "example.package.api.");
            let consumer = execution_consumer(&provider, &format!("module app; using example.package.api; {body}"));

            let errors = consumer
                .check_diagnostics()
                .iter()
                .filter(|diagnostic| diagnostic.severity() == SeverityKind::Error)
                .map(|diagnostic| diagnostic.kind())
                .collect::<Vec<_>>();

            let expected = (!is_valid).then_some(DiagnosticKind::CheckingUndeclaredResultBorrow);

            assert_eq!(errors, Vec::from_iter(expected), "{body}");
        }
    }
}

#[test]
fn a_caller_knows_which_elements_a_function_of_another_package_changes() {
    let provider = compilation(
        r#"
            module api;

            struct Item { mut count: i64; mut size: i64; }

            func first(pos items: &mut [Item; 4]) writes(items[0].count) { items[0].count = 1; }

            func one(pos items: &mut [Item; 4], pos index: usize) requires(index < 4) writes(items[index].count)
            {
                items[index].count = 1;
            }

            func lend(pos items: &mut [Item; 4], pos index: usize) -> &mut Item
                requires(index < 4)
                borrows(&mut items[index])
                writes()
            {
                return &mut items[index];
            }

            func some(pos items: &mut [Item], pos start: usize, pos end: usize)
                requires(start < end, end <= items.length())
                writes(items[start..end])
            {
                items[start].count = 1;
            }
        "#,
    );

    let errors = |writes: &str, body: &str| {
        let consumer = execution_consumer(
            &provider,
            &format!(
                r#"
                    module app;

                    using example.package.api;

                    func high(pos value: i64) requires(value > 5) {{}}

                    func caller(pos items: &mut [example.package.api.Item; 4], pos index: usize, pos other: usize)
                        requires(index < 4, other < 4, index != other)
                        requires(items[0].size > 5, items[0].count > 5, items[1].count > 5)
                        requires(items[index].size > 5, items[index].count > 5, items[other].count > 5)
                        {writes}
                    {{
                        {body}
                    }}
                "#
            ),
        );

        consumer
            .check_diagnostics()
            .iter()
            .filter(|diagnostic| diagnostic.severity() == SeverityKind::Error)
            .map(|diagnostic| diagnostic.kind())
            .collect::<Vec<_>>()
    };

    let unproven = DiagnosticKind::CheckingRequirementNotProven;
    let exceeded = DiagnosticKind::CheckingWriteSetExceeded;

    for (writes, body, expected) in [
        (
            "",
            "example.package.api.first(items); high(items[0].size); high(items[1].count);",
            None,
        ),
        ("", "example.package.api.first(items); high(items[0].count);", Some(unproven)),
        (
            "",
            "example.package.api.one(items, index); high(items[index].size); high(items[other].count);",
            None,
        ),
        (
            "",
            "example.package.api.one(items, index); high(items[index].count);",
            Some(unproven),
        ),
        ("writes(items[0])", "example.package.api.first(items);", None),
        ("writes(items[1])", "example.package.api.first(items);", Some(exceeded)),
        ("writes(items[index].count)", "example.package.api.one(items, index);", None),
        (
            "writes(items[index].size)",
            "example.package.api.one(items, index);",
            Some(exceeded),
        ),
        ("writes(items[other])", "example.package.api.one(items, index);", Some(exceeded)),
        ("writes(items[1..3])", "example.package.api.some(&mut items[..], 1, 3);", None),
        (
            "writes(items[1..3])",
            "example.package.api.some(&mut items[..], 1, 4);",
            Some(exceeded),
        ),
        (
            "writes(items[index])",
            "let item = example.package.api.lend(items, index); item.count = 1;",
            None,
        ),
        (
            "writes(items[index])",
            "let item = example.package.api.lend(items, other); item.count = 1;",
            Some(exceeded),
        ),
    ] {
        assert_eq!(errors(writes, body), Vec::from_iter(expected), "{writes} {body}");
    }
}
