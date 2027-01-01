use bray_diagnostics::DiagnosticKind;
use bray_symbols::ConstantValueKind;
use bray_testing::assert_goal_state_diagnostic_outcome;

use super::fixtures::{compilation, export, implementation_dependency, source_constant_value};
use crate::Compilation;

const SIZES: &str = r#"
    module sizes;

    trait Size
    {
        const func size() -> u32;
    }

    trait Weight
    {
        const func weight() -> u32;
    }

    impl NumberSize = u32(Size)
    {
        const func size() -> u32 { return self; }
    }

    @parts
    impl SizeParts = T(Size)
    {
        const func size() -> u32
        {
            let mut total: u32 = 0;

            for part in parts self
            {
                total = total * 10 + part.size();
            }

            return total;
        }
    }

    internal struct Hidden
    {
        internal amount: u32;
    }

    impl HiddenSize = Hidden(Size)
    {
        const func size() -> u32 { return self.amount + 1; }
    }

    @parts(Size)
    struct Ticket
    {
        internal number: u32;
        internal hidden: Hidden;
    }

    const func ticket(pos number: u32) -> Ticket
    {
        return { number = number, hidden = Hidden { amount = number } };
    }

    struct Plain
    {
        value: u32;
    }
"#;

/// Compiles a package that uses the traits and types of another one.
fn consumer(source: &str) -> Compilation {
    let provider = compilation(SIZES);

    crate::test_support::compilation_with_dependencies(
        &format!(
            "module app; using example.package.sizes; {}",
            source.replace("SIZES", "example.package.sizes")
        ),
        [implementation_dependency(export(&provider))],
    )
}

#[test]
fn a_type_gets_a_trait_of_another_package_from_its_parts() {
    let consumer = consumer(
        r#"
        @parts(SIZES.Size)
        struct Pair<T>
        {
            first: u32;
            second: T;
        }

        @parts(SIZES.Size)
        union Entry
        {
            Empty;
            Sold(ticket: SIZES.Ticket, pair: Pair<u32>);
        }

        const TICKET: u32 = SIZES.ticket(3).size();
        const PAIR: u32 = (Pair<SIZES.Ticket> { first = 2, second = SIZES.ticket(3) }).size();
        const ENTRY: u32 = Entry.Sold(ticket = SIZES.ticket(1), pair = Pair<u32> { first = 4, second = 5 }).size();
        "#,
    );

    assert_goal_state_diagnostic_outcome(consumer.check_diagnostics(), None, "a consumer of the marked implementation");

    let values = ["TICKET", "PAIR", "ENTRY"].map(|name| match source_constant_value(&consumer, name).kind() {
        ConstantValueKind::Integer(value) => value.to_u64(),
        value => panic!("{name} is an integer, not {value:?}"),
    });

    assert_eq!(values, [Some(34), Some(54), Some(165)]);
}

#[test]
fn a_directive_names_a_trait_of_another_package() {
    let cases = [
        (
            "@parts(SIZES.Size) struct Crate { value: SIZES.Plain; }",
            DiagnosticKind::CheckingPartLacksTrait,
        ),
        (
            "@parts(SIZES.Weight) struct Crate { value: u32; }",
            DiagnosticKind::CheckingTraitNotFromParts,
        ),
        (
            "@parts impl Other = T(SIZES.Size) { const func size() -> u32 { return 0; } }",
            DiagnosticKind::CheckingOverlappingImplementation,
        ),
    ];

    for (source, expected) in cases {
        assert_goal_state_diagnostic_outcome(consumer(source).check_diagnostics(), Some(expected), source);
    }
}

#[test]
fn a_marked_implementation_of_another_package_is_brought_in() {
    let provider = compilation(SIZES);

    for (usings, expected) in [
        ("using example.package.sizes;", None),
        // The path of a trait brings in no implementation.
        (
            "using example.package.sizes.Size;",
            Some(DiagnosticKind::CheckingImplementationNotImported),
        ),
        (
            "using example.package.sizes.Size; using example.package.sizes.SizeParts; \
             using example.package.sizes.NumberSize;",
            None,
        ),
        (
            "using example.package.sizes.Size; using example.package.sizes.SizeParts;",
            Some(DiagnosticKind::CheckingImplementationNotImported),
        ),
    ] {
        let consumer = crate::test_support::compilation_with_dependencies(
            &format!("module app; {usings} @parts(example.package.sizes.Size) struct Crate {{ value: u32; }}"),
            [implementation_dependency(export(&provider))],
        );

        assert_goal_state_diagnostic_outcome(consumer.check_diagnostics(), expected, usings);
    }
}

#[test]
fn a_type_has_its_own_implementation_beside_a_marked_one() {
    let consumer = consumer(
        r#"
        struct Crate { value: u32; }

        impl CrateSize = Crate(SIZES.Size) { const func size() -> u32 { return 7; } }

        @parts(SIZES.Size)
        struct Pile { first: Crate; second: (u32, Crate); }

        const PILE: u32 = (Pile { first = Crate { value = 1 }, second = (2, Crate { value = 1 }) }).size();
        "#,
    );

    assert_goal_state_diagnostic_outcome(consumer.check_diagnostics(), None, "an implementation of the consumer");

    // The pair gives 27, which joins the seven of the first part.
    assert!(matches!(
        source_constant_value(&consumer, "PILE").kind(),
        ConstantValueKind::Integer(value) if value.to_u64() == Some(97)
    ));
}

/// The implementation of another package says which of its constraints the parameter of the trait meets. The one in this
/// package says it only where it is used.
#[test]
fn a_part_has_a_generic_implementation_of_this_package() {
    let provider = r#"
        module sends;

        trait Sink
        {
            mut func take(pos value: u32);
        }

        trait Send<Target>
            with(Target: Sink)
        {
            func send(pos target: &mut Target);
        }

        struct Doubled<Target>
            with(Target: Sink)
        {
            target: &mut Target;
        }

        impl DoubledSink = Doubled<Target>(Sink)
            with(Target: Sink)
        {
            mut func take(pos value: u32)
            {
                self.target.take(value);
                self.target.take(value);
            }
        }

        @parts
        impl SendParts = T(Send<TARGET>)
            with(Target: Sink)
        {
            func send(pos target: &mut TARGET)
            {
                for part in parts self
                {
                    part.send(&mut target.*);
                }
            }
        }
    "#;

    let source = r#"
        module app;

        using example.package.sends;

        struct Plain
        {
            value: u32;
        }

        impl PlainSend = Plain(example.package.sends.Send<Target>)
            with(Target: example.package.sends.Sink)
        {
            func send(pos target: &mut Target)
            {
                target.take(self.value);
            }
        }

        struct Silent
        {
            value: u32;
        }

        @parts(example.package.sends.Send)
        struct Crate
        {
            plain: PART;
        }
    "#;

    for target in ["Target", "Doubled<Target>"] {
        let provider = compilation(&provider.replace("TARGET", target));

        for (part, expected) in [
            ("Plain", None),
            ("Silent", Some(DiagnosticKind::CheckingPartLacksTrait)),
        ] {
            let consumer = crate::test_support::compilation_with_dependencies(
                &source.replace("PART", part),
                [implementation_dependency(export(&provider))],
            );

            assert_goal_state_diagnostic_outcome(
                consumer.check_diagnostics(),
                expected,
                &format!("{part} sends to {target}"),
            );
        }
    }
}
