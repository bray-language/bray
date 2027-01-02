use bray_ir::{MirOperationKind, MirPanicPlace};

use super::fixtures::{compilation, execution_consumer};

#[test]
fn imported_callables_keep_the_directive_for_the_place_of_their_panics() {
    let provider = compilation(
        r#"
        module api;

        @track_caller
        func marked(pos value: i32) {}

        func plain(pos value: i32) {}

        struct Meter
        {
            value: i32;

            @track_caller
            static func of(pos value: i32) -> Meter
            {
                return { value = value };
            }
        }
    "#,
    );

    assert!(!provider.check_diagnostics().has_errors(), "{:?}", provider.check_diagnostics());

    for (call, expected) in [
        ("example.package.api.marked(input);", vec![Some(MirPanicPlace::Own)]),
        ("example.package.api.plain(input);", vec![]),
        ("_ = example.package.api.Meter.of(input);", vec![Some(MirPanicPlace::Own)]),
    ] {
        let consumer = execution_consumer(
            &provider,
            &format!(
                r#"
                module app;

                using example.package.api;

                func caller(pos input: i32)
                {{
                    {call}
                }}
            "#
            ),
        );

        assert!(consumer.check_diagnostics().is_empty(), "{:#?}", consumer.check_diagnostics());

        let result = crate::test_support::source_function_lowering(&consumer, "caller");

        let places = crate::test_support::lowered_mir(&result)
            .operations()
            .iter()
            .filter_map(|operation| match operation.kind() {
                MirOperationKind::PlacePanic { call, .. } => Some(*call),
                _ => None,
            })
            .collect::<Vec<_>>();

        assert_eq!(places, expected, "{call}");
    }
}
