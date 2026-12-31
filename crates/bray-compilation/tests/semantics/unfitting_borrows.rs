//! Calls that can't store a shared borrow, because only mutable borrows fit in the storage that they change.

use bray_diagnostics::DiagnosticKind;

use super::support::fixtures::source_errors;

/// Checks a loop that hands a sink a value with a borrow of a variable of the loop, and expects that this borrow either
/// stays out of the sink or can get into it.
fn assert_loop(target: &str, inner: &str, value: &str, declarations: &str, is_kept_out: bool) {
    let source = format!(
        "
        module app;

        using core.memory;

        {declarations}

        struct Target {{ mut count: i32; {target} }}
        struct Text {{ part: &{inner}; }}

        struct Sink
        {{
            out: &mut Target;

            mut func take(pos text: &Text) {{ self.out.count += 1; }}
        }}

        func fill(pos target: &mut Target)
        {{
            let mut sink: Sink = {{ out = target }};

            for index in 0..3
            {{
                let mut number: i32 = index;
                let part: {inner} = {value};

                sink.take(&Text {{ part = &part }});
            }}
        }}
        "
    );

    let errors = source_errors(&source);
    let escape = (DiagnosticKind::CheckingEscapingStorageDependency, "&part".to_owned());

    if is_kept_out {
        assert_eq!(errors, [], "{source}");
    } else {
        assert!(errors.contains(&escape), "{errors:#?}\n{source}");
    }
}

#[test]
fn a_call_stores_a_shared_borrow_only_where_one_fits() {
    for (target, is_kept_out) in [
        ("", true),
        ("mut name: string;", true),
        ("mut last: (&mut i32)?;", true),
        ("mut memory: core.memory.OwnedPointer<i32>;", true),
        ("mut last: (&i32)?;", false),
        ("mut last: (&mut (&i32)?)?;", false),
        ("mut memory: core.memory.OwnedPointer<&i32>;", false),
        ("mut address: DataPointer<i32>;", false),
    ] {
        assert_loop(target, "i32", "number", "", is_kept_out);
    }
}

#[test]
fn a_shared_borrow_that_can_lead_to_a_mutable_one_can_be_stored_as_that() {
    for (part, value, is_kept_out) in [
        ("struct Part { number: i32; }", "{ number = number }", true),
        ("struct Part { number: &i32; }", "{ number = &number }", true),
        ("struct Part { number: &mut i32; }", "{ number = &mut number }", false),
        (
            "struct Part { number: core.memory.Guarded<i32>; }",
            "{ number = core.memory.guarded<i32>(number) }",
            false,
        ),
        (
            "struct Part { address: DataPointer<i32>; }",
            "{ address = core.memory.address_of<i32>(&number) }",
            false,
        ),
    ] {
        assert_loop("mut last: (&mut i32)?;", "Part", value, part, is_kept_out);
    }
}

#[test]
fn generic_code_expects_that_an_unknown_type_has_a_place_for_a_shared_borrow() {
    let source = |condition: &str| {
        format!(
            "
            module app;

            struct Text {{ part: &i32; }}

            struct Sink<D>
            {{
                out: &mut D;

                mut func take(pos text: &Text) {{}}
            }}

            func fill<D>(pos target: &mut D)
                {condition}
            {{
                let mut sink: Sink<D> = {{ out = target }};

                for index in 0..3
                {{
                    sink.take(&Text {{ part = &index }});
                }}
            }}
            "
        )
    };

    let escape = (DiagnosticKind::CheckingEscapingStorageDependency, "&index".to_owned());

    assert_eq!(source_errors(&source("")), [escape]);
    assert_eq!(source_errors(&source("with(self_contained<D>())")), []);
}
