//! Uses of what trusted modules of other packages keep internal.

use bray_diagnostics::{Diagnostic, DiagnosticKind};
use bray_messages::DiagnosticRenderer;
use bray_symbols::ProductKind;
use bray_testing::{assert_goal_state_diagnostic_kind, test_source_inputs};

use super::accessibility::INTERNAL_DECLARATIONS;
use super::fixtures::{
    SPIN_LOCK_SOURCES, compilation, execution_consumer, execution_dependency, standard_library_compilation,
};
use crate::test_support::{compilation_with_dependencies, core_library_dependency, package_identity};
use crate::{Compilation, CompilationOptions, CompilationRequest, SelectedTarget, WorkerBudget};

const OUTSIDE: DiagnosticKind = DiagnosticKind::DeclarationInternalUseOutsideTrustedModule;
const WITHOUT_REASON: DiagnosticKind = DiagnosticKind::DeclarationTrustedModuleWithoutTrusted;

/// Two modules with the same content, and only the first is trusted.
const TWINS: &str = r#"
    trusted module raw
    {
        internal const LIMIT: u32 = 1;

        trusted func anchor() {}
    }

    module plain
    {
        internal const LIMIT: u32 = 1;
    }
"#;

#[test]
fn only_a_trusted_module_uses_what_a_trusted_module_of_another_package_keeps_internal() {
    for (declaration, parameters, expression, path) in INTERNAL_DECLARATIONS {
        for (header, is_trusted) in [("module", false), ("trusted module", true)] {
            let anchor = if is_trusted {
                "trusted func anchor() {}"
            } else {
                ""
            };

            let provider = provider(&format!("{header} api;\n\n{declaration}\n{anchor}"));

            for (acknowledgement, prefix) in [
                (String::new(), "internal "),
                (format!("using internal {path};"), ""),
                ("using internal example.package.api;".to_owned(), ""),
            ] {
                let source = |header: &str| {
                    format!(
                        "{header} app;\nusing example.package.api;\n{acknowledgement}\nfunc check({parameters})\n{{\n    \
                         let result = {prefix}{expression};\n}}"
                    )
                };

                let (ordinary, trusted) = if is_trusted {
                    (vec![OUTSIDE], vec![])
                } else {
                    (vec![], vec![WITHOUT_REASON])
                };

                assert_eq!(errors(&provider, &source("module")), ordinary, "{}", source("module"));

                assert_eq!(
                    errors(&provider, &source("trusted module")),
                    trusted,
                    "{}",
                    source("trusted module")
                );
            }
        }
    }
}

#[test]
fn the_error_names_the_declaration_and_its_module_and_says_what_to_do() {
    let source =
        "module app;\nusing example.package.raw;\nfunc check() -> u32 { return internal example.package.raw.LIMIT; }";

    let consumer = execution_consumer(&provider(TWINS), source);
    let diagnostics = consumer.check_diagnostics();

    assert_goal_state_diagnostic_kind(diagnostics, DiagnosticKind::DeclarationInternalUseOutsideTrustedModule);

    let [diagnostic] = diagnostics.iter().collect::<Vec<_>>()[..] else {
        panic!("one module needs one error: {diagnostics:?}");
    };

    let rendered = DiagnosticRenderer::english().render(diagnostic);

    assert_eq!(
        rendered.message(),
        "only a trusted module can use 'LIMIT', because it is internal to the trusted module 'example.package.raw' of \
         another package"
    );

    assert_eq!(text_at(&consumer, diagnostic), ".LIMIT");

    assert_eq!(
        rendered.notes()[0].message(),
        "use a public declaration, or add `trusted` to every header of this module"
    );
}

#[test]
fn the_error_names_a_declaration_and_not_the_module_on_the_way_to_it() {
    let provider = provider(
        "trusted internal module raw { const LIMIT: u32 = 1; trusted func anchor() {} } module api { func run() {} }",
    );

    let consumer = execution_consumer(
        &provider,
        "module app;\nusing internal example.package.raw;\nfunc check() -> u32 { return example.package.raw.LIMIT; }",
    );

    let messages = consumer
        .check_diagnostics()
        .iter()
        .map(|diagnostic| DiagnosticRenderer::english().render(diagnostic).message().to_owned())
        .collect::<Vec<_>>();

    assert_eq!(
        messages,
        [
            "only a trusted module can use 'LIMIT', because it is internal to the trusted module 'example.package.raw' \
          of another package"
        ]
    );
}

#[test]
fn the_module_around_each_use_decides() {
    let use_of = |module: &str| format!("func check() -> u32 {{ return internal example.package.{module}.LIMIT; }}");
    let body = |module: &str| format!("{{ using example.package.{module}; {} }}", use_of(module));
    let provider = provider(TWINS);

    for (source, expected) in [
        (
            format!("trusted module first {} module second {}", body("raw"), body("plain")),
            vec![],
        ),
        (
            format!("module first {} module second {}", body("raw"), body("plain")),
            vec![OUTSIDE],
        ),
        (
            format!("module first {} module second {}", body("raw"), body("raw")),
            vec![OUTSIDE, OUTSIDE],
        ),
        (
            format!("trusted module first {} trusted module second {}", body("raw"), body("plain")),
            vec![WITHOUT_REASON],
        ),
        // A nested path names another module.
        (
            format!("trusted module app {} module app.nested {}", body("raw"), body("raw")),
            vec![OUTSIDE],
        ),
    ] {
        assert_eq!(errors(&provider, &source), expected, "{source}");
    }
}

#[test]
fn an_acknowledgement_counts_for_all_parts_of_its_module() {
    let uses = "module app; func check(pos value: &example.package.api.Value) -> u32 { return value.data; }";
    let provider = provider("trusted module api; struct Value { internal data: u32; } trusted func anchor() {}");

    let parts = |header: &str| {
        [
            format!("{header} app; using internal example.package.api;"),
            uses.replace("module app", &format!("{header} app")),
        ]
    };

    for (header, expected) in [("module", vec![OUTSIDE]), ("trusted module", vec![])] {
        let parts = parts(header);
        let consumer = consumer_of_sources(&provider, &[&parts[0], &parts[1]], ProductKind::Library);

        assert_eq!(kinds(&consumer), expected, "{header}");
    }
}

#[test]
fn what_an_internal_type_or_module_contains_is_internal_too() {
    let internal_module = "trusted internal module api; func read() -> u32 { return 1; } trusted func anchor() {}";

    let internal_type = r#"
        trusted module api
        {
            internal struct Value
            {
                number: u32;
            }

            trusted func anchor() {}
        }

        module maker
        {
            using api;

            internal func make() -> api.Value
            {
                return api.Value { number = 1 };
            }
        }

        module methods
        {
            using api;

            impl api.Value
            {
                func read() -> u32
                {
                    return self.number;
                }
            }
        }
    "#;

    for (api, expression) in [
        (internal_module, "internal example.package.api.read()"),
        // An ordinary module gives out the value, so only the member shows the trusted one.
        (internal_type, "internal example.package.maker.make().number"),
        (internal_type, "internal example.package.maker.make().read()"),
    ] {
        let provider = provider(api);

        for (header, expected) in [("module", vec![OUTSIDE]), ("trusted module", vec![])] {
            let source = format!("{header} app; using example.package; func check() -> u32 {{ return {expression}; }}");

            assert_eq!(errors(&provider, &source), expected, "{source}");
        }
    }
}

#[test]
fn patterns_and_literals_use_the_fields_that_they_name() {
    let provider = provider(
        r#"
        trusted module api;

        struct Value
        {
            internal data: u32;
        }

        trusted func anchor() {}
        "#,
    );

    for body in [
        "func check(pos value: example.package.api.Value) -> u32 { let { data } = value; return data; }",
        "func check() -> example.package.api.Value { return { data = 1 }; }",
        "func check() -> example.package.api.Value { return example.package.api.Value { data = 1 }; }",
    ] {
        for (header, expected) in [("module", vec![OUTSIDE]), ("trusted module", vec![])] {
            let source = format!("{header} app; using internal example.package.api; {body}");

            assert_eq!(errors(&provider, &source), expected, "{source}");
        }
    }
}

#[test]
fn a_re_export_keeps_the_module_that_declares_the_target() {
    let provider = provider(
        r#"
        trusted module raw
        {
            internal const LIMIT: u32 = 1;

            const OPEN: u32 = 2;

            trusted func anchor() {}
        }

        module plain
        {
            internal const SIZE: u32 = 1;
        }

        module facade
        {
            using internal raw.LIMIT;
            using internal plain.SIZE;

            export raw.LIMIT;
            export plain.SIZE;
        }

        trusted internal module hidden
        {
            using raw;

            export raw.OPEN;

            trusted func anchor() {}
        }
        "#,
    );

    for (path, needs_trust) in [
        ("facade.LIMIT", true),
        ("facade.SIZE", false),
        ("hidden.OPEN", true),
    ] {
        let module = path.split('.').next().expect("a path has a first name");

        for (header, allowed) in [("module", !needs_trust), ("trusted module", needs_trust)] {
            let source = format!(
                "{header} app; using internal example.package.{module}; func check() -> u32 {{ return example.package.{path}; }}"
            );

            assert_eq!(errors(&provider, &source).is_empty(), allowed, "{source}");
        }
    }

    // A re-export of the consumer is a use, and so is each use of it.
    for (header, expected) in [("module", vec![OUTSIDE]), ("trusted module", vec![])] {
        let source =
            format!("{header} app; using internal example.package.raw.LIMIT; export example.package.raw.LIMIT;");

        assert_eq!(errors(&provider, &source), expected, "{source}");
    }
}

#[test]
fn bringing_in_an_internal_implementation_is_a_use() {
    let provider = provider(
        r#"
        module api
        {
            trait Read
            {
                func read() -> u32;
            }

            internal const LIMIT: u32 = 1;
        }

        trusted internal module api.raw
        {
            using api;

            impl NumberRead = u32(api.Read)
            {
                func read() -> u32
                {
                    return self;
                }
            }

            trusted func anchor() {}
        }
        "#,
    );

    for (header, expected) in [("module", vec![OUTSIDE]), ("trusted module", vec![])] {
        let source = format!(
            "{header} app; using internal example.package.api; func check(pos value: u32) -> u32 {{ return value.read(); }}"
        );

        assert_eq!(errors(&provider, &source), expected, "{source}");
    }
}

#[test]
fn an_implementation_for_an_internal_type_is_no_use_by_itself() {
    let provider = provider(
        r#"
        module api
        {
            internal const LIMIT: u32 = 1;
        }

        trusted internal module api.raw
        {
            @parts(Copyable, Equatable)
            struct Pair
            {
                first: u32;
            }

            trusted func anchor() {}
        }
        "#,
    );

    let source = |body: &str| format!("module app; using internal example.package.api; {body}");

    for (body, expected) in [
        ("func check() -> u32 { return example.package.api.LIMIT; }", vec![]),
        (
            "internal func check(pos pair: example.package.api.raw.Pair) -> bool { return pair == pair; }",
            vec![OUTSIDE],
        ),
    ] {
        assert_eq!(errors(&provider, &source(body)), expected, "{body}");
    }
}

#[test]
fn code_that_the_compiler_writes_is_no_use() {
    // The module acknowledges an internal declaration of an ordinary module, so the compiler looks at all of its uses.
    let source = r#"
        module app;

        using core.format;
        using internal example.package.plain;

        func check(pos number: u32) -> u32
        {
            let text = f"{number} and {number:width = 4}";

            return example.package.plain.LIMIT;
        }
    "#;

    let consumer = compilation_with_dependencies(
        source,
        [
            core_library_dependency(&SelectedTarget::baseline()),
            execution_dependency(&provider(TWINS)),
        ],
    );

    assert_eq!(kinds(&consumer), [], "{:?}", consumer.check_diagnostics());
}

#[test]
fn an_implementation_from_parts_keeps_the_access_of_its_own_module() {
    let provider = provider(
        r#"
        trusted module api;

        trait Size
        {
            func size() -> u32;
        }

        internal const ONE: u32 = 1;

        impl NumberSize = u32(Size)
        {
            func size() -> u32
            {
                return self;
            }
        }

        @parts
        impl SizeParts = T(Size)
        {
            func size() -> u32
            {
                let mut total = ONE;

                for part in parts self
                {
                    total = total + part.size();
                }

                return total;
            }
        }

        trusted func anchor() {}
        "#,
    );

    for header in ["module", "trusted module"] {
        let source = format!(
            "{header} app; using example.package.api; @parts(example.package.api.Size) struct Pair {{ first: u32; \
             second: u32; }} func check(pos pair: &Pair) -> u32 {{ return pair.size(); }}"
        );

        let expected = if header == "module" {
            vec![]
        } else {
            vec![WITHOUT_REASON]
        };

        assert_eq!(errors(&provider, &source), expected, "{source}");
    }
}

#[test]
fn what_a_build_leaves_out_can_be_the_reason_for_a_trusted_module() {
    let provider = provider(TWINS);
    let in_use = "func check() -> u32 { return internal example.package.raw.LIMIT; }";

    for left_out in [
        format!("@target(false) trusted module app; using example.package.raw; {in_use}"),
        "@target(false) trusted module app; using internal example.package.raw.LIMIT;".to_owned(),
    ] {
        let sources = ["trusted module app; func ordinary() {}", &left_out];

        assert_eq!(kinds(&consumer_of_sources(&provider, &sources, ProductKind::Library)), []);
    }

    let source =
        format!("trusted module app; using example.package.raw; @test {in_use}").replace(" -> u32 { return", " { _ =");

    for product in [ProductKind::Library, ProductKind::Test] {
        let consumer = consumer_of_sources(&provider, &[&source], product);

        assert!(
            !kinds(&consumer).contains(&WITHOUT_REASON),
            "{:?}",
            consumer.check_diagnostics()
        );

        assert!(!kinds(&consumer).contains(&OUTSIDE), "{:?}", consumer.check_diagnostics());
    }

    // Another error can hide the use.
    let source =
        "trusted module app; using example.package.raw; func check() { _ = internal example.package.raw.MISSING; }";

    assert_eq!(errors(&provider, source), [DiagnosticKind::BindingUnresolvedName]);
}

#[test]
fn a_package_uses_its_own_internals_freely() {
    let consumer = compilation(&format!(
        "{TWINS} module app {{ using internal raw; func check() -> u32 {{ return internal raw.LIMIT; }} }}"
    ));

    assert_eq!(kinds(&consumer), []);
}

fn provider(source: &str) -> Compilation {
    let provider = compilation(source);

    assert!(
        !provider.check_diagnostics().has_errors(),
        "{source}\n{:?}",
        provider.check_diagnostics()
    );

    provider
}

fn errors(provider: &Compilation, source: &str) -> Vec<DiagnosticKind> {
    kinds(&execution_consumer(provider, source))
}

fn consumer_of_sources(provider: &Compilation, sources: &[&str], product: ProductKind) -> Compilation {
    let options = CompilationOptions::new(WorkerBudget::default(), product, SelectedTarget::default());

    let request = CompilationRequest::with_options(
        package_identity(),
        test_source_inputs("consumer", sources.iter().copied()),
        options,
    );

    Compilation::load(request.with_dependency_interfaces([execution_dependency(provider)]))
}

fn kinds(compilation: &Compilation) -> Vec<DiagnosticKind> {
    compilation
        .check_diagnostics()
        .iter()
        .filter(|diagnostic| diagnostic.severity() == bray_diagnostics::SeverityKind::Error)
        .map(Diagnostic::kind)
        .collect()
}

fn text_at<'text>(compilation: &'text Compilation, diagnostic: &Diagnostic) -> &'text str {
    let span = diagnostic.primary_span().expect("the error has a place");
    let source = compilation.source(span.source_id()).expect("the error lies in a source");

    source
        .text_slice(span.resolve(source).range())
        .expect("the error lies in the text")
}

#[test]
fn an_ordinary_module_cannot_open_a_lock_that_another_thread_holds() {
    let provider = standard_library_compilation(SPIN_LOCK_SOURCES);

    let source = |header: &str| {
        format!(
            r#"
            {header} app;

            using core.atomic;
            using std.sync;

            func open(pos lock: &std.sync.SpinLock<u32>)
            {{
                core.atomic.store<u32, 2>(&internal lock.locked, 0);
            }}
            "#
        )
    };

    assert_eq!(errors(&provider, &source("module")), [OUTSIDE]);
    assert_eq!(errors(&provider, &source("trusted module")), []);
}
