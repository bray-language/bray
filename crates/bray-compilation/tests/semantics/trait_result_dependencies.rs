use crate::support::fixtures::{assert_source_errors, assert_storage_flow_error_free, source_errors};
use crate::test_support::{compilation, source_function_diagnostics, source_function_lowering};
use bray_diagnostics::DiagnosticKind;
use bray_testing::assert_goal_state_diagnostic_kind;

#[test]
fn abstract_trait_results_reject_local_storage_escape() {
    let compilation = compilation(
        r#"
            module app;

            trait Project
            {
                func project() -> &bool;
            }

            struct Holder
            {
                value: bool;
            }

            impl HolderProject = Holder(Project)
            {
                func project() -> &bool
                {
                    return &self.value;
                }
            }

            func forward<T>(pos value: &T) -> &bool with(T: Project)
            {
                return value.project();
            }

            func bad() -> &bool
            {
                let local = Holder
                {
                    value = true,
                };

                return forward(&local);
            }
        "#,
    );

    assert_goal_state_diagnostic_kind(
        source_function_lowering(&compilation, "bad").diagnostics(),
        DiagnosticKind::CheckingEscapingStorageDependency,
    );
}

#[test]
fn abstract_trait_results_resolve_local_inputs_with_the_selected_witness() {
    for (result, implementation, valid) in [
        ("bool", "return self.value;", true),
        ("&bool", "return input;", false),
    ] {
        for call in ["value.project(&local)", "value.via_default()"] {
            let source = format!(
                r#"
                module app;

                trait Project<R>
                {{
                    func project(pos input: &bool) -> R;

                    func via_default() -> R
                    {{
                        let local: bool = true;

                        return self.project(&local);
                    }}
                }}

                struct Holder
                {{
                    value: bool;
                }}

                impl HolderProject = Holder(Project< {result}>)
                {{
                    func project(pos input: &bool) -> {result}
                    {{
                        {implementation}
                    }}
                }}

                func forward<T, R>(pos value: &T) -> R with(T: Project<R>)
                {{
                    let local: bool = true;

                    return {call};
                }}

                func caller(pos value: &Holder) -> {result}
                {{
                    return forward<Holder, {result}>(value);
                }}
            "#
            );

            let compilation = compilation(&source);

            assert!(
                !compilation.syntax_tree_result().diagnostics().has_errors(),
                "{source}: {:?}",
                compilation.syntax_tree_result().diagnostics()
            );

            let generic = source_function_diagnostics(&compilation, "forward");

            assert!(!generic.has_errors(), "{source}: {generic:?}");

            let diagnostics = compilation.check_diagnostics();

            if valid {
                assert!(!diagnostics.has_errors(), "{source}: {:?}", diagnostics);
            } else {
                // An implementation follows its trait. `project` doesn't state `borrows(input)`, so the result can't keep
                // the borrow of `input`, and callers rely on that.
                assert_goal_state_diagnostic_kind(diagnostics, DiagnosticKind::CheckingUndeclaredResultBorrow);
            }
        }
    }
}

#[test]
fn abstract_trait_results_preserve_mutable_and_aggregate_dependencies() {
    for (result, receiver, field, body, borrow) in [
        ("&mut bool", "mut ", "mut ", "return &mut self.value;", "&mut "),
        ("&view Marker", "", "", "return &self;", "&"),
        (
            "HolderRef",
            "",
            "",
            r#"return HolderRef
                    {
                        value = &self.value,
                    };"#,
            "&",
        ),
    ] {
        let source = format!(
            r#"
                module app;

                struct HolderRef
                {{
                    value: &bool;
                }}

                trait Marker
                {{
                }}

                impl HolderMarker = Holder(Marker)
                {{
                }}

                trait Project
                {{
                    {receiver}func project() -> {result};
                }}

                struct Holder
                {{
                    {field}value: bool;
                }}

                impl HolderProject = Holder(Project)
                {{
                    {receiver}func project() -> {result}
                    {{
                        {body}
                    }}
                }}

                func forward<T>(pos value: {borrow}T) -> {result} with(T: Project)
                {{
                    return value.project();
                }}

                func bad() -> {result}
                {{
                    let mut local = Holder
                    {{
                        value = true,
                    }};

                    return forward({borrow}local);
                }}

                func good(pos value: {borrow}Holder) -> {result}
                {{
                    return forward(value);
                }}
            "#
        );

        let compilation = compilation(&source);

        assert_goal_state_diagnostic_kind(
            source_function_lowering(&compilation, "bad").diagnostics(),
            DiagnosticKind::CheckingEscapingStorageDependency,
        );

        let flow = source_function_lowering(&compilation, "good");

        assert!(!flow.diagnostics().has_errors(), "{source}: {:?}", flow.diagnostics());
    }
}

#[test]
fn abstract_trait_results_preserve_reborrowed_fields() {
    let compilation = compilation(
        r#"
            module app;

            struct Inner
            {
                value: bool;
            }

            trait Project
            {
                func project() -> &Inner;
            }

            struct Holder
            {
                inner: Inner;
            }

            impl HolderProject = Holder(Project)
            {
                func project() -> &Inner
                {
                    return &self.inner;
                }
            }

            func forward<T>(pos value: &T) -> &bool with(T: Project)
            {
                return &value.project().value;
            }

            func bad() -> &bool
            {
                let local = Holder
                {
                    inner = Inner
                    {
                        value = true,
                    },
                };

                return forward(&local);
            }

            func good(pos value: &Holder) -> &bool
            {
                return forward(value);
            }
        "#,
    );

    assert_goal_state_diagnostic_kind(
        source_function_lowering(&compilation, "bad").diagnostics(),
        DiagnosticKind::CheckingEscapingStorageDependency,
    );

    assert_storage_flow_error_free(&compilation, "good");
}

#[test]
fn abstract_trait_results_substitute_generic_members() {
    let compilation = compilation(
        r#"
            module app;

            trait Project
            {
                func project() -> &bool;
            }

            struct Holder
            {
                value: bool;
            }

            impl HolderProject = Holder(Project)
            {
                func project() -> &bool
                {
                    return &self.value;
                }
            }

            trait Forward
            {
                func forward<U>(pos value: &U) -> &bool with(U: Project) borrows(value);
            }

            struct Adapter
            {
            }

            impl AdapterForward = Adapter(Forward)
            {
                func forward<U>(pos value: &U) -> &bool with(U: Project)
                {
                    return value.project();
                }
            }

            func forward<T, U>(pos adapter: &T, pos value: &U) -> &bool
                with(T: Forward, U: Project)
                borrows(value)
            {
                return adapter.forward(value);
            }

            func bad() -> &bool
            {
                let adapter = Adapter
                {
                };
                let local = Holder
                {
                    value = true,
                };

                return forward(&adapter, &local);
            }

            func good(pos value: &Holder) -> &bool
            {
                let adapter = Adapter
                {
                };

                return forward(&adapter, value);
            }
        "#,
    );

    assert!(!compilation.syntax_tree_result().diagnostics().has_errors());

    assert_goal_state_diagnostic_kind(
        source_function_lowering(&compilation, "bad").diagnostics(),
        DiagnosticKind::CheckingEscapingStorageDependency,
    );

    assert_storage_flow_error_free(&compilation, "good");
}

#[test]
fn a_view_of_a_self_contained_trait_keeps_no_input_borrowed() {
    let declarations = "module app;
        trait Shape with(self_contained<Self>()) { func area() -> u32; }
        trait Loose { func area() -> u32; }
        struct Square { side: u32; }
        struct Lent { side: &u32; }
        struct Drawing { shape: box view Shape; count: u32; }
        impl Square(Shape) { func area() -> u32 { return self.side; } }
        impl Square(Loose) { func area() -> u32 { return self.side; } }
        impl Lent(Loose) { func area() -> u32 { return self.side.*; } }
        func boxed(pos side: &u32) -> box view Shape { return box(Square { side = side.* }); }
        func present(pos side: &u32) -> (box view Shape)? { return box(Square { side = side.* }); }
        func held(pos side: &u32) -> Drawing { return { shape = box(Square { side = side.* }), count = 1 }; }
        func lent(pos square: &Square) -> &view Shape { return &square.*; }
        func loose(pos side: &u32) -> box view Loose { return box(Lent { side = side }); }";

    let accepted = "
        func from_boxed() -> u32
        { let mut side: u32 = 3; let shape = boxed(&side); side = 4; return shape.area() + side; }
        func from_present() -> bool
        { let mut side: u32 = 3; let shape = present(&side); side = 4; return side == 4 && shape matches ?_; }
        func from_held() -> u32
        { let mut side: u32 = 3; let drawing = held(&side); side = 4; return drawing.shape.area() + side; }
        func leaves() -> box view Shape { let side: u32 = 3; return boxed(&side); }";

    assert_eq!(source_errors(&format!("{declarations}{accepted}")), []);

    // A borrow of a view and a view that can hide a borrow keep the input.
    for rejected in [
        "func from_lent() -> u32
        { let mut square = Square { side = 3 }; let shape = lent(&square); square = Square { side = 4 };
        return shape.area(); }",
        "func from_loose() -> u32
        { let mut side: u32 = 3; let shape = loose(&side); side = 4; return shape.area(); }",
    ] {
        let compilation = compilation(&format!("{declarations} {rejected}"));

        assert_goal_state_diagnostic_kind(compilation.check_diagnostics(), DiagnosticKind::CheckingConflictingBorrow);
    }
}

/// A type member of a known type is the type that the implementation gives it, and one that the declaration doesn't know
/// can hold what its type holds.
#[test]
fn a_result_of_a_type_member_keeps_its_input_borrowed() {
    for (case, call, errors) in [
        ("a known implementation", "forward(&bag)", 1),
        ("a fulfillment that names another implementation", "(&outer)(Walk).walk()", 1),
        ("a fulfillment for any part", "(&shelf)(Walk).walk()", 1),
        ("a function for any type", "walked<Bag>(&bag)", 1),
        ("a member without a borrow", "(&bag)(Walk).count()", 0),
    ] {
        let changed = match call {
            _ if call.contains("outer") => "outer.bag",
            _ if call.contains("shelf") => "shelf.part",
            _ => "bag",
        };

        let source = TYPE_MEMBER_RESULTS.replace("CALL", call).replace("CHANGED", changed);

        let expected = vec![(DiagnosticKind::CheckingConflictingBorrow, changed); errors];

        assert_source_errors(&source, &expected, case);
    }
}

const TYPE_MEMBER_RESULTS: &str = r#"
    module app;

    trait Walk
    {
        type Cursor;
        type Count;

        consume func walk() -> Self(Walk).Cursor;
        consume func count() -> Self(Walk).Count;
    }

    struct Bag
    {
        mut item: i32;
    }

    struct BagCursor
    {
        bag: &Bag;
    }

    impl BagWalk = &Bag(Walk)
    {
        type Cursor = BagCursor;
        type Count = i32;

        consume func walk() -> BagCursor
        {
            return { bag = self };
        }

        consume func count() -> i32
        {
            return self.item;
        }
    }

    struct Outer
    {
        mut bag: Bag;
    }

    impl OuterWalk = &Outer(Walk)
    {
        type Cursor = (&Bag)(Walk).Cursor;
        type Count = (&Bag)(Walk).Count;

        consume func walk() -> (&Bag)(Walk).Cursor
        {
            return (&self.bag)(Walk).walk();
        }

        consume func count() -> (&Bag)(Walk).Count
        {
            return (&self.bag)(Walk).count();
        }
    }

    struct Shelf<T>
    {
        mut part: T;
    }

    impl ShelfWalk = &Shelf<T>(Walk)
        with(&T: Walk)
    {
        type Cursor = (&T)(Walk).Cursor;
        type Count = (&T)(Walk).Count;

        consume func walk() -> (&T)(Walk).Cursor
        {
            return (&self.part)(Walk).walk();
        }

        consume func count() -> (&T)(Walk).Count
        {
            return (&self.part)(Walk).count();
        }
    }

    func forward(pos bag: &Bag) -> (&Bag)(Walk).Cursor
    {
        return bag(Walk).walk();
    }

    func walked<T>(pos value: &T) -> (&T)(Walk).Cursor
        with(&T: Walk)
    {
        return value(Walk).walk();
    }

    func use_value<T>(pos value: &T)
    {
        _ = value;
    }

    func caller()
    {
        let mut bag: Bag = { item = 1 };
        let mut outer: Outer = { bag = { item = 1 } };
        let mut shelf: Shelf<Bag> = { part = { item = 1 } };

        let result = CALL;

        CHANGED = { item = 2 };

        use_value(&result);
        use_value(&bag);
        use_value(&outer);
        use_value(&shelf);
    }
"#;
