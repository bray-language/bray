use bray_codegen::CodegenImplementationWitness;
use bray_symbols::{ImplementationInstanceId, ImplementationRequirementKey, ImplementationSelection};

use super::instance::ContextualSelfWitness;
use crate::compilation::CodegenPreparationError;
use crate::compilation::Compilation;
use crate::compilation::binder::binding_query_error;
use crate::compilation::trait_refinement::applied_refined_trait_application;
use crate::fact::CancellationToken;

impl Compilation {
    /// Replaces the associated types in a requirement, such as `[i32; 3](Iterable).Cursor`, with the types that the
    /// implementations give them.
    pub(in crate::compilation::product) fn normalize_codegen_requirement(
        &self,
        requirement: ImplementationRequirementKey,
        cancellation: &CancellationToken,
    ) -> Result<ImplementationRequirementKey, CodegenPreparationError> {
        let context = self.checker_context(cancellation)?;
        let mut normalizer = bray_checker::TypeNormalizer::new(&context, None);

        let subject = normalizer
            .normalize_type(requirement.subject())
            .map_err(crate::compilation::product::realization::codegen_checker_error)?;

        let application = normalizer
            .normalize_trait_application(requirement.trait_application())
            .map_err(crate::compilation::product::realization::codegen_checker_error)?;

        let diagnostics = normalizer.take_diagnostics();

        if diagnostics.has_errors() {
            return Err(CodegenPreparationError::Diagnostics(diagnostics));
        }

        Ok(ImplementationRequirementKey::new(subject, application))
    }

    /// Returns the implementation that a requirement without open types states, or the one that this package selects.
    pub(in crate::compilation::product) fn codegen_implementation(
        &self,
        requirement: ImplementationRequirementKey,
        cancellation: &CancellationToken,
    ) -> Result<ImplementationInstanceId, CodegenPreparationError> {
        // Nothing implements a refinement, not even a view of it. The refined application has the implementation.
        let application =
            applied_refined_trait_application(&self.binding_context(cancellation)?, requirement.trait_application())
                .map_err(binding_query_error)?
                .unwrap_or(requirement.trait_application());

        let requirement = ImplementationRequirementKey::new(requirement.subject(), application);
        let requirement = self.normalize_codegen_requirement(requirement, cancellation)?;
        let selection = self.implementation_selection_result_with_cancellation(requirement, cancellation)?;

        if selection.diagnostics().has_errors() {
            return Err(CodegenPreparationError::Diagnostics(selection.diagnostics().clone()));
        }

        let ImplementationSelection::Selected(implementation) = selection.value() else {
            panic!(
                "a checked requirement selects an implementation: {requirement:?}, actual: {:?}",
                selection.value()
            );
        };

        self.realize_codegen_witness(*implementation)
    }

    /// Returns the implementation that gives the code of a trait its `Self`, with its identity.
    pub(in crate::compilation::product) fn contextual_self_witness(
        &self,
        implementation: ImplementationInstanceId,
        cancellation: &CancellationToken,
    ) -> Result<ContextualSelfWitness, CodegenPreparationError> {
        let implementation = self.realize_codegen_witness(implementation)?;
        let data = self.semantic_value_store()?.implementation_instance_data(implementation);

        let definition =
            self.portable_codegen_symbol_key(&self.binding_context(cancellation)?, data.definition().into_any())?;

        let specialization = self.codegen_specialization(data.substitution())?;

        let identity = CodegenImplementationWitness::try_new(definition, specialization)
            .expect("the key of an implementation names an implementation");

        Ok((identity, implementation))
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::codegen::test_support::{
        consumer_of, imported_consumer, library_dependency, reachability_for_compilation, unchecked_imported_consumer,
    };
    use bray_diagnostics::{DiagnosticArg, DiagnosticKind, DiagnosticNote, DiagnosticNoteKind};
    use bray_ir::MirUnitKey;

    /// A type whose destructor or finalizer calls a trait member through a constraint of the type.
    fn ending_library(visibility: &str, end: &str) -> String {
        format!(
            r#"
            module templates;

            {visibility}trait Ending
            {{
                func end()
                    executes(pure, total);
            }}

            struct Owner<T>
                with(T: Ending)
            {{
                internal value: T;

                {end}

                func peek() -> &T
                {{
                    return &self.value;
                }}
            }}

            struct Child {{}}

            impl ChildEnding = Child(Ending)
            {{
                func end()
                    executes(pure, total) {{}}
            }}

            func make() -> Owner<Child>
            {{
                return {{ value = Child {{}} }};
            }}

            func finish<T>(pos owner: Owner<T>)
                with(T: Ending, disposable<T>())
            {{
                owner.peek().end();
            }}

            struct Holder
            {{
                internal owner: Owner<Child>;
            }}

            func make_holder() -> Holder
            {{
                return {{ owner = make() }};
            }}

            struct Pair<T>
            {{
                internal first: T;
                internal second: T;
            }}

            impl PairEnding = Pair<T>(Ending)
                with(T: Ending)
            {{
                func end()
                    executes(pure, total)
                {{
                    self.first.end();
                    self.second.end();
                }}
            }}

            func make_nested() -> Owner<Pair<Child>>
            {{
                return {{ value = Pair<Child> {{ first = Child {{}}, second = Child {{}} }} }};
            }}
            "#
        )
    }

    #[test]
    fn an_imported_value_uses_the_implementations_of_its_type() {
        // An implementation of the consumer satisfies the same constraint, and must not be mixed in. A `using` for the
        // whole module would bring in the one that it replaces.
        let own = "using example.dependency.templates.Child; using example.dependency.templates.Ending; impl OtherEnding = example.dependency.templates.Child(example.dependency.templates.Ending) { func end() executes(pure, total) {} }";

        let module = "using example.dependency.templates;";

        for (visibility, declarations) in [("", module), ("internal ", module), ("", own)] {
            for end in [
                "destruct() { self.value.end(); }",
                "finalize() { self.value.end(); }",
            ] {
                for (functions, body) in [
                    (
                        ["make"].as_slice(),
                        "let owner = example.dependency.templates.make(); _ = owner.peek();",
                    ),
                    (
                        ["finish", "make"].as_slice(),
                        "example.dependency.templates.finish(example.dependency.templates.make());",
                    ),
                    (
                        ["make"].as_slice(),
                        "let owners = [example.dependency.templates.make()]; _ = owners;",
                    ),
                    (["make_holder"].as_slice(), "_ = example.dependency.templates.make_holder();"),
                    (
                        ["make_nested"].as_slice(),
                        "let owner = example.dependency.templates.make_nested(); _ = owner.peek();",
                    ),
                ] {
                    let usings = if declarations == own {
                        functions
                            .iter()
                            .map(|function| format!("using example.dependency.templates.{function};\n"))
                            .collect()
                    } else {
                        String::new()
                    };

                    let consumer = imported_consumer(
                        &ending_library(visibility, end),
                        &format!("module app;\n\n{declarations}\n{usings}\n\nfunc main()\n{{\n{body}\n}}\n"),
                    );

                    let reachability = reachability_for_compilation(
                        &consumer,
                        crate::BuildConfiguration::Development.codegen_options(),
                    );

                    let own_bodies = reachability
                        .graph()
                        .instances()
                        .iter()
                        .filter(|instance| matches!(instance.key().template(), MirUnitKey::Bound(_)))
                        .count();

                    assert_eq!(own_bodies, 1, "only `main` is a body of the consumer: {end}, {body}");
                }
            }
        }
    }

    #[test]
    fn a_generic_trait_member_uses_the_implementations_of_its_arguments() {
        let consumer = imported_consumer(
            r#"
                module templates;

                trait Ending
                {
                    func end()
                        executes(pure, total);
                }

                struct Owner<T>
                    with(T: Ending)
                {
                    internal value: T;

                    func peek() -> &T
                    {
                        return &self.value;
                    }
                }

                struct Child {}

                impl ChildEnding = Child(Ending)
                {
                    func end()
                        executes(pure, total) {}
                }

                func make() -> Owner<Child>
                {
                    return { value = Child {} };
                }

                trait Visitor
                {
                    func visit<T>(pos owner: &Owner<T>)
                        with(T: Ending);
                }

                struct Walker {}

                impl WalkerVisitor = Walker(Visitor)
                {
                    func visit<T>(pos owner: &Owner<T>)
                        with(T: Ending)
                    {
                        owner.peek().end();
                    }
                }

                func make_walker() -> Walker
                {
                    return {};
                }
            "#,
            r#"
                module app;

                using example.dependency.templates;

                func main()
                {
                    let owner = example.dependency.templates.make();

                    example.dependency.templates.make_walker().visit(&owner);
                }
            "#,
        );

        for configuration in [
            crate::BuildConfiguration::Development,
            crate::BuildConfiguration::Release,
        ] {
            reachability_for_compilation(&consumer, configuration.codegen_options());
        }
    }

    #[test]
    fn an_implementation_uses_the_implementations_that_its_caller_has() {
        // `run` names a type whose implementation needs `Self: Ordered`. Only the library knows how `Names` has it. The
        // functions in between don't have to repeat that condition.
        let library = |constraints: &str| {
            r#"
                module templates;

                trait Ordered
                {
                    func length() -> usize
                        executes(pure, total);

                    func run() -> usize
                    {
                        return forwarded<Self, Direct<Self>>(&self);
                    }
                }

                internal trait Strategy<S>
                {
                    static func measure(pos sequence: &S) -> usize;
                }

                internal struct Direct<S> {}

                impl DirectStrategy = Direct<S>(Strategy<S>)
                    with(S: Ordered)
                {
                    static func measure(pos sequence: &S) -> usize
                    {
                        return sequence.length();
                    }
                }

                internal func forwarded<S, Chosen>(pos sequence: &S) -> usize
                    with(CONSTRAINTS)
                {
                    return measured<S, Chosen>(sequence);
                }

                internal func measured<S, Chosen>(pos sequence: &S) -> usize
                    with(CONSTRAINTS)
                {
                    return Chosen(Strategy<S>).measure(sequence);
                }

                internal struct Names {}

                impl NamesOrdered = Names(Ordered)
                {
                    func length() -> usize
                        executes(pure, total)
                    {
                        return 3;
                    }
                }

                func count() -> usize
                {
                    let names: Names = {};

                    return names.run();
                }
            "#
            .replace("CONSTRAINTS", constraints)
        };

        for constraints in ["S: Ordered, Chosen: Strategy<S>", "Chosen: Strategy<S>"] {
            let consumer = imported_consumer(
                &library(constraints),
                r#"
                module app;

                using example.dependency.templates;

                func main()
                {
                    _ = example.dependency.templates.count();
                }
            "#,
            );

            for configuration in [
                crate::BuildConfiguration::Development,
                crate::BuildConfiguration::Release,
            ] {
                reachability_for_compilation(&consumer, configuration.codegen_options());
            }
        }
    }

    #[test]
    fn a_member_of_a_trait_hands_over_the_implementation_that_it_asks_of_a_value() {
        // `write` asks for `Shown<Self>`, and only the library knows how `Pair` and `Sum` have what that takes.
        let library = r#"
            module templates;

            trait Target
            {
                mut func put(pos value: u32);

                mut func write<Value>(pos value: &Value)
                    with(Value: Shown<Self>)
                {
                    value.show(&mut self);
                }
            }

            trait Shown<Destination>
                with(Destination: Target)
            {
                func show(pos to: &mut Destination);
            }

            internal struct Sum
            {
                mut total: u32;
            }

            impl SumTarget = Sum(Target)
            {
                mut func put(pos value: u32)
                {
                    self.total += value;
                }
            }

            internal struct Pair<A>
            {
                first: A;
            }

            impl NumberShown = u32(Shown<Destination>)
                with(Destination: Target)
            {
                func show(pos to: &mut Destination)
                {
                    to.put(self);
                }
            }

            impl PairShown = Pair<A>(Shown<Destination>)
                with(Destination: Target, A: Shown<Destination>)
            {
                func show(pos to: &mut Destination)
                {
                    self.first.show(to);
                }
            }

            func count() -> u32
            {
                let mut sum: Sum = { total = 0 };
                let pair: Pair<u32> = { first = 3 };

                sum.write(&pair);

                return sum.total;
            }
        "#;

        let consumer = imported_consumer(
            library,
            r#"
                module app;

                using example.dependency.templates.count;

                func main()
                {
                    _ = example.dependency.templates.count();
                }
            "#,
        );

        for configuration in [
            crate::BuildConfiguration::Development,
            crate::BuildConfiguration::Release,
        ] {
            reachability_for_compilation(&consumer, configuration.codegen_options());
        }
    }

    #[test]
    fn a_type_with_the_self_and_a_parameter_of_a_trait_keeps_what_both_implement() {
        // `Target` counts the condition about `Copyable`, which no implementation satisfies, and only the library knows
        // how `u32` and `Sum` have what `Shown` takes.
        for (own, shown) in [
            ("U: Named", "U: Named"),
            ("U: Named", "D: Target<U>, U: Named"),
            ("U: Copyable, Self: Named", "D: Target<U>, U: Copyable"),
        ] {
            let library = format!(
                r#"
                    module templates;

                    trait Named {{ func name() -> u32; }}

                    trait Target<U>
                        with({own})
                    {{
                        mut func write<Value>(pos value: &Value)
                            with(Value: Shown<Self, U>)
                        {{
                            value.show(&mut self);
                        }}
                    }}

                    trait Shown<D, U>
                        with({shown})
                    {{
                        func show(pos to: &mut D);
                    }}

                    internal struct Sum {{ mut total: u32; }}
                    internal struct Item {{ number: u32; }}

                    impl NumberNamed = u32(Named) {{ func name() -> u32 {{ return 5; }} }}
                    impl SumNamed = Sum(Named) {{ func name() -> u32 {{ return 6; }} }}
                    impl SumTarget = Sum(Target<u32>) {{}}

                    impl ItemShown = Item(Shown<D, U>)
                        with({shown})
                    {{
                        func show(pos to: &mut D) {{ _ = to; }}
                    }}

                    func count()
                    {{
                        let mut sum: Sum = {{ total = 0 }};

                        sum.write(&Item {{ number = 3 }});
                    }}
                "#
            );

            let consumer = imported_consumer(
                &library,
                r#"
                    module app;

                    using example.dependency.templates.count;

                    func main()
                    {
                        example.dependency.templates.count();
                    }
                "#,
            );

            for configuration in [
                crate::BuildConfiguration::Development,
                crate::BuildConfiguration::Release,
            ] {
                reachability_for_compilation(&consumer, configuration.codegen_options());
            }
        }
    }

    #[test]
    fn an_implementation_with_an_open_condition_is_stated_for_other_packages() {
        // `PartEnding` applies in `HolderEnding` only because `S` has the condition that it needs. The consumer
        // doesn't import it, so the library has to say that it is the one.
        let library = r#"
            module templates;

            trait Sink
            {
                mut func add();
            }

            trait Ending<S>
            {
                func end(pos sink: &mut S);
            }

            struct Part {}

            impl PartEnding = Part(Ending<S>)
                with(S: Sink)
            {
                func end(pos sink: &mut S)
                {
                    sink.add();
                }
            }

            impl NullableEnding = T?(Ending<S>)
                with(T: Ending<S>, S: Sink)
            {
                func end(pos sink: &mut S)
                {
                    if let ?value = &self
                    {
                        value.end(sink);
                    }
                }
            }

            struct Holder
            {
                part: Part?;
            }

            impl HolderEnding = Holder(Ending<S>)
                with(S: Sink)
            {
                func end(pos sink: &mut S)
                {
                    self.part(Ending<S>).end(sink);
                }
            }

            func holder() -> Holder
            {
                return { part = none };
            }
        "#;

        let consumer = imported_consumer(
            library,
            r#"
            module app;

            using example.dependency.templates.Ending;
            using example.dependency.templates.HolderEnding;
            using example.dependency.templates.Sink;
            using example.dependency.templates.holder;

            struct Counter {}

            impl CounterSink = Counter(example.dependency.templates.Sink)
            {
                mut func add() {}
            }

            func main()
            {
                let mut counter: Counter = {};

                let made = example.dependency.templates.holder();

                made(example.dependency.templates.Ending<Counter>).end(&mut counter);
            }
        "#,
        );

        for configuration in [
            crate::BuildConfiguration::Development,
            crate::BuildConfiguration::Release,
        ] {
            reachability_for_compilation(&consumer, configuration.codegen_options());
        }
    }

    #[test]
    fn an_open_implementation_leaves_a_type_equal_to_the_type_that_the_consumer_names() {
        // The implementation of `Part` needs `T: Ending`, which a function states in `make` and a method in `Maker`. A
        // consumer selects what satisfies it, so the types are the same whether the consumer imports `PartEnding` or not.
        let library = r#"
                module templates;

                trait Ending
                {
                    func end();
                }

                struct Part<T>
                {
                    internal value: T;
                }

                impl PartEnding = Part<T>(Ending)
                    with(T: Ending)
                {
                    func end()
                    {
                        self.value.end();
                    }
                }

                struct Holder<A>
                    with(A: Ending)
                {
                    internal value: A?;

                    func finish()
                    {
                        if let ?value = &self.value
                        {
                            value.end();
                        }
                    }
                }

                func make<T>() -> Holder<Part<T>>
                    with(T: Ending)
                {
                    return { value = none };
                }

                struct Maker<T>
                {
                    internal value: T?;

                    func make() -> Holder<Part<T>>
                        with(T: Ending)
                    {
                        return { value = none };
                    }
                }

                func maker<T>() -> Maker<T>
                {
                    return { value = none };
                }
            "#;

        let named = "using example.dependency.templates.Ending;
            using example.dependency.templates.make;
            using example.dependency.templates.maker;";

        let annotation = ": example.dependency.templates.Holder<example.dependency.templates.Part<Mine>> ";

        for (imports, annotation) in [
            ("using example.dependency.templates;", annotation),
            ("using example.dependency.templates;", ""),
            (named, ""),
        ] {
            let consumer = r#"
                module app;

                IMPORTS

                struct Mine {}

                impl MineEnding = Mine(example.dependency.templates.Ending)
                {
                    func end() {}
                }

                func main()
                {
                    let mut made ANNOTATION= example.dependency.templates.make<Mine>();
                    let maker = example.dependency.templates.maker<Mine>();

                    made = maker.make();
                    made.finish();
                }
            "#
            .replace("IMPORTS", imports)
            .replace("ANNOTATION", annotation);

            let consumer = imported_consumer(library, &consumer);

            for configuration in [
                crate::BuildConfiguration::Development,
                crate::BuildConfiguration::Release,
            ] {
                reachability_for_compilation(&consumer, configuration.codegen_options());
            }
        }
    }

    /// The types of a library whose implementations need something of their type arguments, and `declarations`.
    fn conditional_library(declarations: &str) -> String {
        format!(
            r#"
            module templates;

            trait Ending
            {{
                func end();
            }}

            struct Part<T>
            {{
                internal value: T;
            }}

            impl PartEnding = Part<T>(Ending)
                with(T: Ending)
            {{
                func end()
                {{
                    self.value.end();
                }}
            }}

            struct Holder<A>
                with(A: Ending)
            {{
                internal value: A?;

                func finish()
                {{
                    if let ?value = &self.value
                    {{
                        value.end();
                    }}
                }}
            }}

            struct Maker<T>
            {{
                internal value: T?;

                {declarations}
            "#
        )
    }

    const MAKER: &str = "}

            func maker<T>() -> Maker<T>
            {
                return { value = none };
            }";

    fn assert_generates_code(consumer: &crate::Compilation) {
        assert!(
            !consumer.check_diagnostics().has_errors(),
            "{:#?}",
            consumer.check_diagnostics()
        );

        for configuration in [
            crate::BuildConfiguration::Development,
            crate::BuildConfiguration::Release,
        ] {
            reachability_for_compilation(consumer, configuration.codegen_options());
        }
    }

    #[test]
    fn a_method_leaves_what_it_promises_to_its_caller() {
        // The library has an implementation that could fit, but the condition of the method says nothing about it.
        let composite = "func make() -> Holder<Part<T>>
                    with(Part<T>: Ending)
                {
                    return { value = none };
                }";

        let parameter = "func make() -> Holder<T>
                    with(T: Ending)
                {
                    return { value = none };
                }";

        let blanket = "trait Other
            {
                func other();
            }

            impl OtherEnding = T(Ending)
                with(T: Other)
            {
                func end()
                {
                    self.other();
                }
            }";

        let part = "example.dependency.templates.Part<Mine>";

        for (method, more, subject) in [(composite, "", part), (parameter, blanket, "Mine")] {
            for annotation in ["", ": example.dependency.templates.Holder<SUBJECT> "] {
                let consumer = r#"
                    module app;

                    using example.dependency.templates.Ending;
                    using example.dependency.templates.Holder;
                    using example.dependency.templates.Part;
                    using example.dependency.templates.maker;

                    struct Mine {}

                    impl MineEnding = SUBJECT(example.dependency.templates.Ending)
                    {
                        func end() {}
                    }

                    func main()
                    {
                        let maker = example.dependency.templates.maker<Mine>();
                        let mut made ANNOTATION= maker.make();

                        made.finish();
                    }
                "#
                .replace("ANNOTATION", annotation)
                .replace("SUBJECT", subject);

                let library = conditional_library(&format!("{method}\n{MAKER}\n{more}"));

                assert_generates_code(&unchecked_imported_consumer(&library, &consumer, &[]));
            }
        }
    }

    #[test]
    fn an_imported_implementation_fits_a_type_that_the_consumer_names() {
        // `HolderClosing` and the argument of `Taking` need `Part<T>: Ending`, which `T: Ending` gives them. The consumer
        // selects the same for `Part<Mine>`.
        let library = conditional_library(&format!(
            "{MAKER}

            trait Closing
            {{
                func close();
            }}

            impl HolderClosing = Holder<Part<T>>(Closing)
                with(T: Ending)
            {{
                func close()
                {{
                    if let ?value = &self.value
                    {{
                        value.end();
                    }}
                }}
            }}

            struct Same<A>
                with(A: Equatable<A>)
            {{
                internal value: A?;
            }}

            impl SameClosing = Same<T?>(Closing)
                with(T: Equatable<T>)
            {{
                func close() {{}}
            }}

            trait Taking<A>
            {{
                func take(pos value: &A);
            }}

            impl MakerTaking = Maker<T>(Taking<Holder<Part<T>>>)
                with(T: Ending)
            {{
                func take(pos value: &Holder<Part<T>>)
                {{
                    value.finish();
                }}
            }}

            func empty<A>() -> Holder<A>
                with(A: Ending)
            {{
                return {{ value = none }};
            }}

            func same<A>() -> Same<A>
                with(A: Equatable<A>)
            {{
                return {{ value = none }};
            }}"
        ));

        assert_generates_code(&unchecked_imported_consumer(
            &library,
            r#"
                module app;

                using example.dependency.templates;

                struct Mine {}

                impl MineEnding = Mine(example.dependency.templates.Ending)
                {
                    func end() {}
                }

                func main()
                {
                    let held = example.dependency.templates.empty<example.dependency.templates.Part<Mine>>();
                    let plain = example.dependency.templates.same<i32?>();
                    let maker = example.dependency.templates.maker<Mine>();

                    maker.take(&held);
                    held.close();
                    plain.close();
                }
            "#,
            &[],
        ));
    }

    #[test]
    fn a_trait_method_leaves_what_it_promises_about_its_own_type_to_its_caller() {
        let library = conditional_library(&format!(
            "{MAKER}

            trait Holding
            {{
                type Item;

                func hold()
                    with(Self: Ending)
                {{
                    let mut held: Holder<Part<Self>> = {{ value = none }};

                    held.finish();
                }}

                func hold_item()
                    with(Item: Ending)
                {{
                    let mut held: Holder<Part<Item>> = {{ value = none }};

                    held.finish();
                }}
            }}"
        ));

        for method in ["hold", "hold_item"] {
            let consumer = r#"
                module app;

                using example.dependency.templates.Ending;
                using example.dependency.templates.Holding;

                struct Mine {}

                impl MineEnding = Mine(example.dependency.templates.Ending)
                {
                    func end() {}
                }

                impl MineHolding = Mine(example.dependency.templates.Holding)
                {
                    type Item = Mine;
                }

                func main()
                {
                    let mine: Mine = {};

                    mine.METHOD();
                }
            "#
            .replace("METHOD", method);

            assert_generates_code(&unchecked_imported_consumer(&library, &consumer, &[]));
        }
    }

    #[test]
    fn a_type_can_name_its_own_implementation_with_self() {
        let library = conditional_library(
            "func held() -> Holder<Self>
                with(T: Ending)
            {
                return { value = none };
            }

            func held_part() -> Holder<Part<Self>>
                with(T: Ending)
            {
                return { value = none };
            }
        }

        impl MakerEnding = Maker<T>(Ending)
            with(T: Ending)
        {
            func end() {}
        }

        impl Maker<T>
        {
            func held_outside() -> Holder<Self>
                with(T: Ending)
            {
                return { value = none };
            }
        }

        func maker<T>() -> Maker<T>
        {
            return { value = none };
        }",
        );

        for method in ["held", "held_part", "held_outside"] {
            let consumer = r#"
                module app;

                using example.dependency.templates.Ending;
                using example.dependency.templates.maker;

                struct Mine {}

                impl MineEnding = Mine(example.dependency.templates.Ending)
                {
                    func end() {}
                }

                func main()
                {
                    let maker = example.dependency.templates.maker<Mine>();
                    let mut held = maker.METHOD();

                    held.finish();
                }
            "#
            .replace("METHOD", method);

            assert_generates_code(&unchecked_imported_consumer(&library, &consumer, &[]));
        }
    }

    /// A trait whose members call each other, with conditions about `Self` on the trait or on the members.
    fn holding_library(trait_condition: &str, member_condition: &str) -> String {
        conditional_library(&format!(
            "{MAKER}

            trait Holding
                {trait_condition}
            {{
                func hold<K>(pos key: &K)
                    {member_condition}
                {{
                    self.end();

                    let mut held: Holder<Part<Self>> = {{ value = none }};

                    held.finish();
                }}

                func all<K>(pos key: &K)
                    {member_condition}
                {{
                    self.hold<K>(key);
                }}
            }}

            func through<S>(pos subject: &S)
                with(S: Holding, S: Ending, disposable<S>())
            {{
                let key: i32 = 1;

                subject.hold<i32>(&key);
                subject.all<i32>(&key);
            }}"
        ))
    }

    const SELF_CONDITION: &str = "with(Self: Ending)";

    const SELF_CONDITIONS: [(&str, &str); 3] = [
        (SELF_CONDITION, SELF_CONDITION),
        (SELF_CONDITION, ""),
        ("", SELF_CONDITION),
    ];

    #[test]
    fn a_generic_function_hands_over_the_implementation_for_self() {
        for (trait_condition, member_condition) in SELF_CONDITIONS {
            let consumer = r#"
                module app;

                using example.dependency.templates.Ending;
                using example.dependency.templates.Holding;
                using example.dependency.templates.through;

                struct Mine {}

                impl MineEnding = Mine(example.dependency.templates.Ending)
                {
                    func end() {}
                }

                impl MineHolding = Mine(example.dependency.templates.Holding) {}

                func main()
                {
                    let mine: Mine = {};

                    example.dependency.templates.through<Mine>(&mine);
                }
            "#;

            assert_generates_code(&unchecked_imported_consumer(
                &holding_library(trait_condition, member_condition),
                consumer,
                &[],
            ));
        }
    }

    #[test]
    fn a_trait_member_hands_over_the_implementation_for_self() {
        // The program can't select the implementations of the middle package itself.
        for (trait_condition, member_condition) in SELF_CONDITIONS {
            for call in [
                "own.hold<i32>(&1);",
                "own.all<i32>(&1);",
                "example.dependency.templates.through<Own>(&own);",
            ] {
                assert_middle_generates_code(&holding_library(trait_condition, member_condition), call);
            }
        }
    }

    /// Generates code for a program that calls a function of a middle package. That function runs `statements` with
    /// `own`, whose implementations only the middle package can select.
    fn assert_middle_generates_code(library: &str, statements: &str) {
        assert_middle_with_implementations(
            library,
            "impl OwnHolding = Own(example.dependency.templates.Holding) {}",
            statements,
        );
    }

    fn assert_middle_with_implementations(library: &str, implementations: &str, statements: &str) {
        let base = library_dependency("example.dependency", library, [], &[]);

        let middle = r#"
            module middle;

            using example.dependency.templates;

            struct Own {}

            impl OwnEnding = Own(example.dependency.templates.Ending)
            {
                func end() {}
            }

            IMPLEMENTATIONS

            func run<U>(pos other: &U)
            {
                let own: Own = {};

                STATEMENTS
            }
        "#
        .replace("IMPLEMENTATIONS", implementations)
        .replace("STATEMENTS", statements);

        let middle = library_dependency("example.middle", &middle, [base.clone()], &[]);

        let consumer = consumer_of(
            r#"
                module app;

                using example.middle.middle.run;

                func main()
                {
                    example.middle.middle.run<i32>(&1);
                }
            "#,
            [base, middle],
            &[],
        );

        assert_generates_code(&consumer);
    }

    #[test]
    fn a_type_with_self_equals_the_type_that_names_the_implementing_type() {
        for (trait_condition, member_condition) in SELF_CONDITIONS {
            let ending_condition = match member_condition {
                "" => "with(disposable<Self>())",
                _ => "with(Self: Ending, disposable<Self>())",
            };

            for held in ["Self", "Part<Self>"] {
                let library = conditional_library(&format!(
                    "{MAKER}

                    trait Holding
                        {trait_condition}
                    {{
                        func give() -> Holder<{held}>
                            {member_condition}
                        {{
                            return {{ value = none }};
                        }}

                        func all()
                            {ending_condition}
                        {{
                            let mut held = self.give();

                            held.finish();
                        }}
                    }}

                    func through<S>(pos subject: &S)
                        with(S: Holding, S: Ending, disposable<S>())
                    {{
                        let mut held = subject.give();

                        held.finish();
                        subject.all();
                    }}"
                ));

                assert_middle_generates_code(
                    &library,
                    "let mut held = own.give();

                    held.finish();
                    own.all();
                    example.dependency.templates.through<Own>(&own);",
                );
            }
        }
    }

    #[test]
    fn the_order_of_the_conditions_about_self_has_no_influence() {
        for conditions in [
            "Self: Ending, Holder<Self>: Ending",
            "Holder<Self>: Ending, Self: Ending",
        ] {
            let library = conditional_library(&format!(
                "{MAKER}

                impl HolderEnding = Holder<A>(Ending)
                    with(A: Ending)
                {{
                    func end() {{}}
                }}

                trait Holding
                    with({conditions})
                {{
                    func give() -> Holder<Holder<Self>>
                    {{
                        return {{ value = none }};
                    }}

                    func all()
                        with(disposable<Self>())
                    {{
                        let mut held = self.give();

                        held.finish();
                    }}
                }}"
            ));

            assert_middle_generates_code(
                &library,
                "let mut held = own.give();

                held.finish();
                own.all();",
            );
        }
    }

    #[test]
    fn a_condition_of_a_generic_trait_keeps_its_implementation() {
        for condition in ["Self: Convert<A>", "A: Convert<A>"] {
            let subject = &condition[..condition.find(':').expect("a condition has a subject")];

            let library = conditional_library(&format!(
                "{MAKER}

                trait Convert<A>
                {{
                    func convert(pos value: &A);
                }}

                struct Tag<S, A>
                    with(S: Convert<A>)
                {{
                    internal subject: S?;
                    internal value: A?;

                    func finish()
                    {{
                        if let ?subject = &self.subject
                        {{
                            if let ?value = &self.value
                            {{
                                subject.convert(&value);
                            }}
                        }}
                    }}
                }}

                trait Holding<A>
                    with({condition})
                {{
                    func give() -> Tag<{subject}, A>
                    {{
                        return {{ subject = none, value = none }};
                    }}

                    func all()
                        with(disposable<{subject}>(), disposable<A>())
                    {{
                        let mut held = self.give();

                        held.finish();
                    }}
                }}"
            ));

            assert_middle_with_implementations(
                &library,
                "impl OwnConvert = Own(example.dependency.templates.Convert<Own>)
                {
                    func convert(pos value: &Own) {}
                }

                impl OwnHolding = Own(example.dependency.templates.Holding<Own>) {}",
                "let mut held = own.give();

                held.finish();
                own.all();",
            );
        }
    }

    #[test]
    fn a_program_uses_an_implementation_for_an_array_that_it_does_not_know() {
        let library = conditional_library(&format!(
            "{MAKER}

            trait Holding
            {{
                func hold() {{}}
            }}"
        ));

        assert_middle_with_implementations(
            &library,
            "impl PairHolding = [i32; 2](example.dependency.templates.Holding) {}",
            "let pair: [i32; 2] = [1, 2];

            pair.hold();",
        );
    }

    #[test]
    fn a_trait_member_hands_over_what_an_implementation_for_self_needs() {
        let library = conditional_library(&format!(
            "{MAKER}

            trait Holding
            {{
                func one<K>(pos key: &K)
                    with(Part<Self>: Ending)
                {{
                    let mut held: Holder<Part<Self>> = {{ value = none }};

                    held.finish();
                }}

                func hold()
                    with(Self: Ending)
                {{
                    let mut held: Holder<Part<Self>> = {{ value = none }};

                    held.finish();
                    self.one<i32>(&1);
                }}
            }}"
        ));

        assert_middle_generates_code(&library, "own.hold(); own.one<i32>(&1);");
    }

    #[test]
    fn a_member_with_a_condition_about_self_can_state_what_it_returns() {
        let library = conditional_library(&format!(
            "{MAKER}

            trait Holding
            {{
                func size() -> i32
                    with(Self: Ending)
                    ensures(result == 1)
                {{
                    self.end();

                    let mut held: Holder<Self> = {{ value = none }};

                    held.finish();

                    return 1;
                }}
            }}"
        ));

        assert_middle_generates_code(&library, "own.size();");
    }

    #[test]
    fn defaults_and_predicates_of_a_trait_know_what_it_asks_for() {
        // The consumer uses `PartHolding`, but doesn't import `PartCount`, which the trait asks for.
        let library = conditional_library(&format!(
            "{MAKER}

            trait Count
            {{
                const func count() -> i32
                    executes(pure, total);
            }}

            impl PartCount = Part<T>(Count)
                with(T: Ending)
            {{
                const func count() -> i32
                    executes(pure, total)
                {{
                    return 3;
                }}
            }}

            trait Holding
                with(Self: Count)
            {{
                predicate fits(value: &Self) = value.count() == 3;

                func hold(size: i32 = self.count()) {{}}

                func check()
                    requires(assert(fits(&self))) {{}}
            }}

            impl PartHolding = Part<T>(Holding)
                with(T: Ending) {{}}

            func part<T>(value: T) -> Part<T>
            {{
                return {{ value = value }};
            }}

            func through<S>(pos subject: &S)
                with(S: Holding, disposable<S>())
                requires(assert(S(Holding).fits(subject))) {{}}"
        ));

        for call in [
            "part.hold();",
            "part.check();",
            "example.dependency.templates.through(&part);",
        ] {
            let consumer = r#"
                module app;

                using example.dependency.templates.Ending;
                using example.dependency.templates.Holding;
                using example.dependency.templates.PartHolding;
                using example.dependency.templates.part;
                using example.dependency.templates.through;

                struct Mine {}

                impl MineEnding = Mine(example.dependency.templates.Ending)
                {
                    func end() {}
                }

                func main()
                {
                    let part = example.dependency.templates.part<Mine>(value = {});

                    CALL
                }
            "#
            .replace("CALL", call);

            assert_generates_code(&unchecked_imported_consumer(&library, &consumer, &[]));
        }
    }

    #[test]
    fn an_implementation_brings_what_its_trait_asks_of_a_type_member() {
        let library = conditional_library(&format!(
            "{MAKER}

            struct Leaf {{}}

            impl LeafEnding = Leaf(Ending)
            {{
                func end() {{}}
            }}

            trait Holding
                with(Item: Ending)
            {{
                type Item;

                func item() -> Item;

                func hold()
                    with(disposable<Item>())
                {{
                    let item = self.item();

                    item.end();
                }}
            }}

            impl PartHolding = Part<T>(Holding)
            {{
                type Item = Leaf;

                func item() -> Leaf
                {{
                    return {{}};
                }}
            }}

            func part() -> Part<i32>
            {{
                return {{ value = 1 }};
            }}"
        ));

        let consumer = r#"
            module app;

            using example.dependency.templates.Holding;
            using example.dependency.templates.PartHolding;
            using example.dependency.templates.part;

            func main()
            {
                let part = example.dependency.templates.part();

                part.hold();
            }
        "#;

        assert_generates_code(&unchecked_imported_consumer(&library, consumer, &[]));
    }

    #[test]
    fn an_implementation_brings_what_its_trait_asks_for() {
        // The consumer uses `PartHolding`, but doesn't import `PartEnding`, which the trait asks for.
        let library = conditional_library(&format!(
            "{MAKER}

            trait Holding
                with(Self: Ending)
            {{
                func hold()
                {{
                    self.end();
                }}
            }}

            impl PartHolding = Part<T>(Holding)
                with(T: Ending) {{}}

            func part<T>(value: T) -> Part<T>
            {{
                return {{ value = value }};
            }}

            func through<S>(pos subject: &S)
                with(S: Holding, disposable<S>())
            {{
                subject.hold();
            }}"
        ));

        for call in [
            "part.hold();",
            "example.dependency.templates.through(&part);",
        ] {
            let consumer = r#"
                module app;

                using example.dependency.templates.Ending;
                using example.dependency.templates.Holding;
                using example.dependency.templates.PartHolding;
                using example.dependency.templates.part;
                using example.dependency.templates.through;

                struct Mine {}

                impl MineEnding = Mine(example.dependency.templates.Ending)
                {
                    func end() {}
                }

                func main()
                {
                    let part = example.dependency.templates.part<Mine>(value = {});

                    CALL
                }
            "#
            .replace("CALL", call);

            assert_generates_code(&unchecked_imported_consumer(&library, &consumer, &[]));
        }
    }

    #[test]
    fn a_package_passes_on_what_it_leaves_out_for_itself() {
        // The middle package selects `LeafEnding` itself, but its own consumer imports neither implementation.
        let base = library_dependency(
            "example.dependency",
            &conditional_library(&format!(
                "{MAKER}

                struct Leaf {{}}

                impl LeafEnding = Leaf(Ending)
                {{
                    func end() {{}}
                }}

                func make() -> Holder<Part<Leaf>>
                {{
                    return {{ value = none }};
                }}"
            )),
            [],
            &[],
        );

        for import in ["", "using example.dependency.templates.LeafEnding;"] {
            let middle = r#"
                module middle;

                using example.dependency.templates.make;
                IMPORT

                func run<U>(pos other: &U)
                {
                    let mut made = example.dependency.templates.make();

                    made.finish();
                }
            "#
            .replace("IMPORT", import);

            let middle = library_dependency("example.middle", &middle, [base.clone()], &[]);

            let consumer = consumer_of(
                r#"
                    module app;

                    using example.middle.middle.run;

                    struct Mine {}

                    func main()
                    {
                        let mine: Mine = {};

                        example.middle.middle.run<Mine>(&mine);
                    }
                "#,
                [base.clone(), middle],
                &[],
            );

            assert_generates_code(&consumer);
        }
    }

    #[test]
    fn an_endless_condition_is_not_followed() {
        // Selection refuses `WrapShow` for `Wrap<T>`, so only the condition of the method satisfies the type.
        library_dependency(
            "example.dependency",
            r#"
                module templates;

                trait Show
                {
                    func show();
                }

                struct Wrap<T>
                {
                    internal value: T?;
                }

                impl WrapShow = Wrap<T>(Show)
                    with(Wrap<Wrap<T>>: Show)
                {
                    func show() {}
                }

                struct Boxed<A>
                    with(A: Show)
                {
                    internal value: A?;
                }

                struct Maker<T>
                {
                    internal value: T?;

                    func make() -> Boxed<Wrap<T>>
                        with(Wrap<T>: Show)
                    {
                        return { value = none };
                    }
                }
            "#,
            [],
            &[],
        );
    }

    #[test]
    fn types_with_different_implementations_differ() {
        let library = ending_library("", "destruct() { self.value.end(); }");

        let consumer = |declarations: &str| {
            format!(
                r#"
                module app;
                {declarations}

                func take(pos owner: example.dependency.templates.Owner<example.dependency.templates.Child>)
                {{
                    _ = owner.peek();
                }}

                func peek<T>(pos owner: &example.dependency.templates.Owner<T>)
                    with(T: example.dependency.templates.Ending)
                {{
                    owner.peek().end();
                }}

                func main()
                {{
                    let owner = example.dependency.templates.make();

                    peek(&owner);
                    take(owner);
                }}
                "#
            )
        };

        imported_consumer(&library, &consumer("using example.dependency.templates;"));

        let mixed = unchecked_imported_consumer(
            &library,
            &consumer(
                "using example.dependency.templates.Child;
                using example.dependency.templates.Ending;
                using example.dependency.templates.Owner;
                using example.dependency.templates.make;
                impl OtherEnding = example.dependency.templates.Child(example.dependency.templates.Ending)
                    { func end() executes(pure, total) {} }",
            ),
            &[],
        );

        let diagnostics = mixed.check_diagnostics().iter().collect::<Vec<_>>();

        assert_eq!(diagnostics.len(), 2, "each call mixes two implementations: {diagnostics:#?}");

        for mismatch in diagnostics {
            assert_eq!(mismatch.kind(), DiagnosticKind::CheckingIncompatibleExpressionType);

            assert_eq!(
                mismatch.notes(),
                [
                    DiagnosticNote::new(DiagnosticNoteKind::UseSameImplementation)
                        .with_arg(DiagnosticArg::referenced_name(bray_testing::diagnostic_name(
                            "example.dependency.templates.ChildEnding"
                        )))
                        .with_arg(DiagnosticArg::declaration_name(bray_testing::diagnostic_name(
                            "app.OtherEnding"
                        )))
                ]
            );
        }
    }
}
