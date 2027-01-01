use bray_diagnostics::DiagnosticKind;

use super::fixtures::{compilation, compilation_from_sources, execution_consumer};
use crate::SelectedTarget;
use crate::test_support::{compilation_with_dependencies, core_library_dependency};

#[test]
fn imported_internal_declarations_require_lexical_acknowledgement() {
    for (declaration, parameters, expression, path) in [
        (
            r#"
            internal func hidden() -> i32
            {
                return 1;
            }
            "#,
            "",
            "example.package.api.hidden()",
            "example.package.api.hidden",
        ),
        (
            r#"
            internal static number: i32 = 1;
            "#,
            "",
            "example.package.api.number",
            "example.package.api.number",
        ),
        (
            r#"
            struct Value
            {
                internal data: i32;
            }
            "#,
            "pos value: &example.package.api.Value",
            "value.data",
            "example.package.api.Value.data",
        ),
        (
            r#"
            struct Value
            {
                internal func read<T>(pos input: T) -> i32
                    with(disposable<T>())
                {
                    return 1;
                }
            }
            "#,
            "pos value: &example.package.api.Value",
            "value.read<bool>(true)",
            "example.package.api.Value.read",
        ),
        (
            r#"
            struct Value
            {
                internal static func read() -> i32
                {
                    return 1;
                }
            }
            "#,
            "",
            "example.package.api.Value.read()",
            "example.package.api.Value.read",
        ),
        (
            r#"
            struct Value
            {
                marker: i32;

                internal construct() -> Self
                {
                    return
                    {
                        marker = 0
                    };
                }
            }
            "#,
            "",
            "example.package.api.Value()",
            "example.package.api.Value",
        ),
        (
            r#"
            struct Value
            {
                marker: i32;

                internal construct make() -> Self
                {
                    return
                    {
                        marker = 0
                    };
                }
            }
            "#,
            "",
            "example.package.api.Value.make()",
            "example.package.api.Value.make",
        ),
    ] {
        let provider = compilation(&format!("module api;\n\n{declaration}"));

        assert!(
            provider.check_diagnostics().is_empty(),
            "{declaration}\n{:?}",
            provider.check_diagnostics()
        );

        for (acknowledgement, prefix, valid) in [
            ("".to_owned(), "", false),
            ("".to_owned(), "internal ", true),
            (format!("using internal {path};"), "", true),
        ] {
            let source = format!(
                r#"
                module app;

                using example.package.api;
                {acknowledgement}

                func check({parameters})
                {{
                    let result = {prefix}{expression};
                }}
                "#
            );

            let consumer = execution_consumer(&provider, &source);
            let diagnostics = consumer.check_diagnostics();

            if valid {
                assert!(!diagnostics.has_errors(), "{source}\n{diagnostics:?}");
            } else {
                assert!(
                    diagnostics
                        .iter()
                        .any(|diagnostic| diagnostic.kind() == DiagnosticKind::BindingInaccessibleName),
                    "{source}\n{diagnostics:?}"
                );
            }
        }
    }
}

#[test]
fn imported_visibility_is_capped_by_type_and_module_ancestors() {
    for (module, provider) in [
        (
            "api",
            compilation(
                r#"
            module api;

            internal struct Value
            {
                static func read() -> i32
                {
                    return 1;
                }
            }
            "#,
            ),
        ),
        (
            "api",
            compilation(
                r#"
            internal module api;

            struct Value
            {
                static func read() -> i32
                {
                    return 1;
                }
            }
            "#,
            ),
        ),
        (
            "api.nested",
            compilation_from_sources([
                "internal module api;",
                r#"
            module api.nested;

            struct Value
            {
                static func read() -> i32
                {
                    return 1;
                }
            }
            "#,
            ]),
        ),
    ] {
        for (prefix, valid) in [("", false), ("internal ", true)] {
            let source = format!(
                r#"
                module app;

                using example.package;

                using internal example.package.{module};

                func check()
                {{
                    let result = {prefix}example.package.{module}.Value.read();
                }}
                "#
            );

            // Ordinary using supplies reachability without acknowledging the internal scopes.
            let source = if valid {
                source
            } else {
                source.replace("using internal", "using")
            };

            let consumer = execution_consumer(&provider, &source);
            let diagnostics = consumer.check_diagnostics();

            if valid {
                assert!(!diagnostics.has_errors(), "{source}\n{diagnostics:?}");
            } else {
                assert!(
                    diagnostics
                        .iter()
                        .any(|diagnostic| diagnostic.kind() == DiagnosticKind::BindingInaccessibleName),
                    "{source}\n{diagnostics:?}"
                );
            }
        }
    }
}

#[test]
fn a_package_and_the_compiler_can_provide_parts_of_one_module() {
    // The contract of `core.memory.read` names other declarations that the compiler provides.
    let source = r#"
        trusted module app;

        using core.memory;

        trusted func first(pos values: DataPointer<u8>) -> u8
            requires(
                trusted core.memory.valid_read<u8>(pointer = values, count = 1),
                trusted core.memory.initialized_as<u8>(pointer = values),
                trusted core.memory.aligned_for<u8>(pointer = values)
            )
            uses(raw_memory)
        {
            return trusted core.memory.read<u8>(values);
        }

        func size(pos layout: core.memory.MemoryLayout) -> usize
        {
            return layout.bytes;
        }
    "#;

    let compilation = compilation_with_dependencies(source, [core_library_dependency(&SelectedTarget::baseline())]);
    let diagnostics = compilation.check_diagnostics();

    assert!(diagnostics.is_empty(), "{diagnostics:?}");
}

#[test]
fn package_prefixed_modules_preserve_declared_ancestor_caps() {
    let provider = compilation_from_sources([
        "internal module example.package;",
        r#"
        module example.package.nested;

        func read() -> i32
        {
            return 1;
        }
        "#,
    ]);

    assert!(provider.check_diagnostics().is_empty());

    for (acknowledgement, prefix, valid) in [
        ("", "", false),
        ("using internal example.package.nested;", "", true),
        ("using internal example.package;", "", false),
        ("", "internal ", true),
    ] {
        let source = format!(
            r#"
            module app;

            using example.package;
            {acknowledgement}

            func check() -> i32
            {{
                return {prefix}example.package.nested.read();
            }}
            "#
        );

        let consumer = execution_consumer(&provider, &source);
        let diagnostics = consumer.check_diagnostics();

        if valid {
            assert!(diagnostics.is_empty(), "{source}\n{diagnostics:?}");
        } else {
            assert!(
                diagnostics
                    .iter()
                    .any(|diagnostic| diagnostic.kind() == DiagnosticKind::BindingInaccessibleName),
                "{source}\n{diagnostics:?}"
            );
        }
    }

    for visibility in ["", "internal "] {
        let source = format!(
            r#"
            {visibility}module independent;

            func read() -> i32
            {{
                return 1;
            }}
            "#
        );

        let provider = compilation_from_sources(["internal module example.package;", &source]);

        let consumer = execution_consumer(
            &provider,
            r#"
            module app;

            using internal example.package;

            func check() -> i32
            {
                return example.package.independent.read();
            }
            "#,
        );

        let diagnostics = consumer.check_diagnostics();

        assert_eq!(
            diagnostics.is_empty(),
            visibility.is_empty(),
            "a package reference neither adds a root-module cap nor grants access: {diagnostics:?}"
        );
    }

    let provider = compilation(
        r#"
        internal module example.package.nested;

        func read() -> i32
        {
            return 1;
        }
        "#,
    );

    let consumer = execution_consumer(
        &provider,
        r#"
        module app;

        using internal example.package;

        func check() -> i32
        {
            return example.package.nested.read();
        }
        "#,
    );

    assert!(
        consumer
            .check_diagnostics()
            .iter()
            .any(|diagnostic| diagnostic.kind() == DiagnosticKind::BindingInaccessibleName)
    );
}

#[test]
fn acknowledgement_does_not_cover_sibling_declarations_or_consumers() {
    let provider = compilation(
        r#"
        module api;

        internal func first() -> i32
        {
            return 1;
        }

        internal func second() -> i32
        {
            return 2;
        }
        "#,
    );

    for (expression, valid) in [
        ("example.package.api.first()", true),
        ("example.package.api.second()", false),
    ] {
        let source = format!(
            r#"
            module app;

            using example.package.api;
            using internal example.package.api.first;

            func check()
            {{
                let result = {expression};
            }}
            "#
        );

        let consumer = execution_consumer(&provider, &source);
        let diagnostics = consumer.check_diagnostics();

        bray_testing::assert_error_free(diagnostics, valid, &source);
    }

    let consumer = execution_consumer(
        &provider,
        r#"
        module app;

        using example.package.api;

        func check()
        {
            let result = example.package.api.first();
        }
        "#,
    );

    assert!(
        consumer
            .check_diagnostics()
            .iter()
            .any(|diagnostic| diagnostic.kind() == DiagnosticKind::BindingInaccessibleName)
    );
}

#[test]
fn acknowledgement_does_not_flow_through_call_or_field_results() {
    let provider = compilation(
        r#"
        module api;

        struct Child
        {
            internal secret: i32;
        }

        struct Value
        {
            internal secret: i32;
            child: Child;
        }

        internal func get() -> Value
        {
            return { secret = 1, child = { secret = 2 } };
        }

        internal static value: Value = { secret = 1, child = { secret = 2 } };

        struct Factory
        {
            internal static func create() -> Value
            {
                return { secret = 1, child = { secret = 2 } };
            }
        }
        "#,
    );

    assert!(provider.check_diagnostics().is_empty());

    for (acknowledged, expression, field) in [
        ("get", "get().secret", "Value.secret"),
        ("value", "value.secret", "Value.secret"),
        ("Factory.create", "Factory.create().secret", "Value.secret"),
        ("value", "value.child.secret", "Child.secret"),
    ] {
        for field_acknowledged in [false, true] {
            let field_using = if field_acknowledged {
                format!("using internal example.package.api.{field};")
            } else {
                String::new()
            };

            let source = format!(
                r#"
                module app;

                using example.package.api;
                using internal example.package.api.{acknowledged};
                {field_using}

                func check() -> i32
                {{
                    return example.package.api.{expression};
                }}
                "#
            );

            let consumer = execution_consumer(&provider, &source);
            let diagnostics = consumer.check_diagnostics();

            if field_acknowledged {
                assert!(diagnostics.is_empty(), "{source}\n{diagnostics:?}");
            } else {
                assert!(
                    diagnostics
                        .iter()
                        .any(|diagnostic| diagnostic.kind() == DiagnosticKind::BindingInaccessibleName
                            && diagnostic
                                .primary_span()
                                .is_some_and(|span| crate::test_support::diagnostic_at_call(
                                    &consumer,
                                    diagnostic,
                                    span.source_id(),
                                    &source,
                                    "secret",
                                ))),
                    "{source}\n{diagnostics:?}"
                );
            }
        }
    }
}

#[test]
fn inherent_members_use_the_same_type_and_member_acknowledgement() {
    for (declaration, parameters, expression, member) in [
        (
            "internal func read() -> i32 { return 1; }",
            "pos value: &example.package.api.Value",
            "value.read()",
            "Value.read",
        ),
        (
            "internal func read<T>(pos input: T) -> i32 with(disposable<T>()) { return 1; }",
            "pos value: &example.package.api.Value",
            "value.read<bool>(true)",
            "Value.read",
        ),
        (
            "internal static func read() -> i32 { return 1; }",
            "",
            "example.package.api.Value.read()",
            "Value.read",
        ),
        (
            "internal construct() -> Self { return { marker = 1 }; }",
            "",
            "example.package.api.Value()",
            "Value",
        ),
        (
            "internal construct make() -> Self { return { marker = 1 }; }",
            "",
            "example.package.api.Value.make()",
            "Value.make",
        ),
    ] {
        let provider = compilation(&format!(
            r#"
            module api;

            struct Value
            {{
                marker: i32;
            }}

            struct Other {{}}

            impl Value
            {{
                {declaration}
            }}
            "#
        ));

        assert!(provider.check_diagnostics().is_empty(), "{declaration}");

        let mut acknowledgements = vec![("Other", false), ("Value", true)];

        if member != "Value" {
            acknowledgements.push((member, true));
        }

        for (path, valid) in acknowledgements {
            let source = format!(
                r#"
                module app;

                using example.package.api;
                using internal example.package.api.{path};

                func check({parameters})
                {{
                    let result = {expression};
                }}
                "#
            );

            let consumer = execution_consumer(&provider, &source);
            let diagnostics = consumer.check_diagnostics();

            if valid {
                assert!(!diagnostics.has_errors(), "{source}\n{diagnostics:?}");
            } else {
                assert!(
                    diagnostics
                        .iter()
                        .any(|diagnostic| diagnostic.kind() == DiagnosticKind::BindingInaccessibleName),
                    "{source}\n{diagnostics:?}"
                );
            }
        }
    }
}

/// Provider package whose `api` module declares only an internal `hidden` function.
const INTERNAL_HIDDEN_PROVIDER: &str = r#"
module api;

internal func hidden() -> i32
{
    return 1;
}
"#;

#[test]
fn source_namespace_reexports_require_consumer_acknowledgement() {
    let provider = compilation(INTERNAL_HIDDEN_PROVIDER);

    for (acknowledgement, prefix, valid) in [
        ("", "", false),
        ("using internal facade.hidden;", "", true),
        ("", "internal ", true),
    ] {
        let source = format!(
            r#"
            module facade
            {{
                using internal example.package.api.hidden;
                export example.package.api.hidden;
            }}

            module app
            {{
                using facade;
                {acknowledgement}

                func check() -> i32
                {{
                    return {prefix}facade.hidden();
                }}
            }}
            "#
        );

        let consumer = execution_consumer(&provider, &source);
        let diagnostics = consumer.check_diagnostics();

        if valid {
            assert!(diagnostics.is_empty(), "{source}\n{diagnostics:?}");
        } else {
            assert!(
                diagnostics
                    .iter()
                    .any(|diagnostic| diagnostic.kind() == DiagnosticKind::BindingInaccessibleName),
                "{source}\n{diagnostics:?}"
            );
        }
    }
}

#[test]
fn internal_reexports_preserve_identity_without_transferring_acknowledgement() {
    let provider = compilation_from_sources([
        r#"
        module original;

        internal func hidden() -> i32
        {
            return 1;
        }

        func visible() -> i32
        {
            return 2;
        }
        "#,
        r#"
        module api;

        using original;
        using internal original.hidden;
        export original.hidden;
        export original.visible;
        "#,
    ]);

    for (expression, valid) in [
        ("example.package.api.visible()", true),
        ("example.package.api.hidden()", false),
        ("internal example.package.api.hidden()", true),
    ] {
        let source = format!(
            r#"
            module app;

            using example.package.api;

            func check()
            {{
                let result = {expression};
            }}
            "#
        );

        let consumer = execution_consumer(&provider, &source);
        let diagnostics = consumer.check_diagnostics();

        bray_testing::assert_error_free(diagnostics, valid, &source);
    }
}

#[test]
fn public_defaults_and_generic_bodies_keep_definition_site_internal_references() {
    let provider = compilation(
        r#"
        module api;

        internal const func hidden() -> i32
        {
            return 7;
        }

        const func read<T>(pos count: i32 = hidden()) -> i32
        {
            if count == hidden()
            {
                return 14;
            }

            return count;
        }
        "#,
    );

    let consumer = crate::test_support::compilation_with_dependencies(
        r#"
        module app;

        using example.package.api;

        const DEFAULTED: i32 = example.package.api.read<bool>();
        const EXPLICIT: i32 = example.package.api.read<bool>(4);
        "#,
        [super::fixtures::implementation_dependency(
            super::fixtures::export(&provider),
        )],
    );

    assert!(consumer.check_diagnostics().is_empty(), "{:?}", consumer.check_diagnostics());

    for (name, expected) in [("DEFAULTED", 14), ("EXPLICIT", 4)] {
        let value = super::fixtures::source_constant_value(&consumer, name);

        assert!(
            matches!(value.kind(), bray_symbols::ConstantValueKind::Integer(integer)
            if integer.to_u64() == Some(expected)),
            "{name}: {value:?}"
        );
    }
}

#[test]
fn aggregate_field_writes_require_the_same_access_as_field_reads() {
    let provider = compilation(
        r#"
        module api;

        struct Value
        {
            internal data: i32 = 1;
        }
        "#,
    );

    for (acknowledgement, valid) in [
        ("", false),
        ("using internal example.package.api.Value.data;", true),
    ] {
        let source = format!(
            r#"
            module app;

            using example.package.api;
            {acknowledgement}

            func check() -> example.package.api.Value
            {{
                return
                {{
                    data = 2
                }};
            }}
            "#
        );

        let consumer = execution_consumer(&provider, &source);
        let diagnostics = consumer.check_diagnostics();

        bray_testing::assert_diagnostic_free(diagnostics, valid, &source);
    }
}

#[test]
fn available_internal_metadata_does_not_root_unused_executable_templates() {
    let provider = compilation(
        r#"
        module api;

        func visible() -> i32
        {
            return 1;
        }

        internal func hidden() -> i32
        {
            return 2;
        }
        "#,
    );

    let bundle = super::fixtures::export(&provider);

    assert!(bundle.surface().symbols().symbols().iter().any(|symbol| {
        let bray_symbols::ExternalSymbolKeyData::Declaration {
            identity: bray_symbols::ExternalDeclarationIdentity::Name(name),
            ..
        } = symbol.key().data()
        else {
            return false;
        };

        name.as_str() == "hidden" && symbol.visibility() == bray_symbols::MemberVisibility::Internal
    }));

    let dependency = super::fixtures::implementation_dependency(bundle);

    let consumer = crate::test_support::compilation_with_dependencies(
        r#"
        module app;

        using example.package.api;

        func main()
        {
            let value = example.package.api.visible();
        }
        "#,
        [dependency],
    );

    assert!(!consumer.check_diagnostics().has_errors(), "{:?}", consumer.check_diagnostics());

    assert_eq!(
        consumer
            .codegen_instance_count_for_test(|key| matches!(key, bray_ir::MirUnitKey::ImportedExecutable(_)))
            .expect("fixture `codegen_instance_count_for_test` call must succeed"),
        1
    );
}

#[test]
fn dependency_reexports_keep_the_defining_visibility_and_identity() {
    let provider = compilation(INTERNAL_HIDDEN_PROVIDER);

    let proxy = super::fixtures::named_library(
        "proxy.package",
        r#"
            module api;

            using internal example.package.api.hidden;
            export example.package.api.hidden;
        "#,
        [super::fixtures::execution_dependency(&provider)],
    );

    let proxy_bundle = super::fixtures::export(&proxy);

    let [edge] = proxy_bundle.surface().re_exports() else {
        panic!("proxy must contain exactly its internal re-export");
    };

    assert_eq!(edge.visibility(), bray_symbols::MemberVisibility::Internal);

    let bray_package_interface::InterfaceSymbolReference::Dependency { dependency, key } = edge.target() else {
        panic!("the re-export must retain the provider's symbol identity");
    };

    let provider_bundle = super::fixtures::export(&provider);
    let provider_surface = provider_bundle.surface();

    let origin = provider_surface
        .symbols()
        .symbols()
        .iter()
        .find(|record| {
            matches!(record.key().data(), bray_symbols::ExternalSymbolKeyData::Declaration {
            kind: bray_symbols::SymbolKind::Function,
            identity: bray_symbols::ExternalDeclarationIdentity::Name(name),
            ..
        } if name.as_str() == "hidden")
        })
        .expect("the provider exports its internal hidden function's identity");

    let slot = dependency.to_index().expect("the dependency slot is representable");

    assert_eq!(key, origin.key());

    assert_eq!(
        proxy_bundle.surface().dependencies()[slot].package(),
        provider_surface.symbols().package()
    );

    for (acknowledgement, valid) in [("", false), ("internal ", true)] {
        let source = format!(
            r#"
            module app;

            using proxy.package.api;

            func check()
            {{
                let result = {acknowledgement}proxy.package.api.hidden();
            }}
            "#
        );

        let consumer = crate::test_support::compilation_with_dependencies(
            &source,
            [
                super::fixtures::execution_dependency(&provider),
                super::fixtures::execution_dependency(&proxy),
            ],
        );

        let diagnostics = consumer.check_diagnostics();

        bray_testing::assert_error_free(diagnostics, valid, &source);

        if !valid {
            let caller = crate::test_support::source_function_body_key(&consumer, "check");
            let source_id = caller.source().source_id();

            assert!(
                diagnostics.iter().any(|diagnostic| {
                    diagnostic.kind() == DiagnosticKind::BindingInaccessibleName
                        && crate::test_support::diagnostic_at_call(
                            &consumer,
                            diagnostic,
                            source_id,
                            &source,
                            "proxy.package.api.hidden()",
                        )
                }),
                "{diagnostics:?}"
            );
        }
    }
}

#[test]
fn inaccessible_trait_candidates_do_not_make_public_member_selection_ambiguous() {
    let provider = compilation(
        r#"
        module api;

        struct Value
        {
        }

        trait Visible
        {
            func read() -> i32;
        }

        internal trait Hidden
        {
            func read() -> bool;
        }

        impl VisibleImpl = Value(Visible)
        {
            func read() -> i32
            {
                return 1;
            }
        }

        impl HiddenImpl = Value(Hidden)
        {
            func read() -> bool
            {
                return true;
            }
        }
        "#,
    );

    assert!(provider.check_diagnostics().is_empty(), "{:?}", provider.check_diagnostics());

    for (expression, result) in [
        ("value.read()", "i32"),
        ("value(internal example.package.api.Hidden).read()", "bool"),
    ] {
        let source = format!(
            r#"
            module app;

            using example.package.api;

            func check(pos value: &example.package.api.Value) -> {result}
            {{
                return {expression};
            }}
            "#
        );

        let consumer = execution_consumer(&provider, &source);
        let diagnostics = consumer.check_diagnostics();

        assert!(diagnostics.is_empty(), "{source}\n{diagnostics:?}");
    }
}

#[test]
fn destructuring_requires_the_same_field_acknowledgement_as_selection() {
    let provider = compilation(
        r#"
        module api;

        struct Value
        {
            internal data: i32;
        }
        "#,
    );

    for (acknowledgement, valid) in [
        ("", false),
        ("using internal example.package.api.Value.data;", true),
    ] {
        let source = format!(
            r#"
            module app;

            using example.package.api;
            {acknowledgement}

            func check(pos value: example.package.api.Value) -> i32
            {{
                let {{ data }} = value;

                return data;
            }}
            "#
        );

        let consumer = execution_consumer(&provider, &source);
        let diagnostics = consumer.check_diagnostics();

        bray_testing::assert_diagnostic_free(diagnostics, valid, &source);

        if !valid {
            assert!(
                diagnostics
                    .iter()
                    .any(|diagnostic| diagnostic.kind() == DiagnosticKind::BindingInaccessibleName)
            );
        }
    }
}

#[test]
fn trait_type_projections_reuse_the_admitted_trait_visibility() {
    for (module_visibility, trait_visibility, public) in [
        ("", "", true),
        ("", "internal ", false),
        ("internal ", "", false),
    ] {
        let provider_source = format!(
            r#"
            {module_visibility}module example.package.api;

            {trait_visibility}trait Provides
            {{
                type Item;
            }}

            struct Value
            {{
            }}

            impl Provided = Value(Provides)
            {{
                type Item = i32;
            }}

            internal struct SourceHolder
            {{
                item: Value(Provides).Item;
            }}
            "#
        );

        let provider = compilation(&provider_source);

        assert!(provider.check_diagnostics().is_empty());

        for (acknowledgement, valid) in [
            ("", public),
            ("using internal example.package.api.Provides;", true),
            ("using internal example.package.api;", true),
        ] {
            let scope_access = if !module_visibility.is_empty() && valid {
                "internal "
            } else {
                ""
            };

            let source = format!(
                r#"
                module consumer;

                using {scope_access}example.package.api;
                {acknowledgement}

                internal struct Holder
                {{
                    item: example.package.api.Value(example.package.api.Provides).Item;
                }}
                "#
            );

            let consumer = execution_consumer(&provider, &source);
            let diagnostics = consumer.check_diagnostics();

            bray_testing::assert_diagnostic_free(
                diagnostics,
                valid,
                format_args!(
                    "module={module_visibility:?}, trait={trait_visibility:?}, \
                 acknowledgement={acknowledgement:?}"
                ),
            );
        }
    }
}
