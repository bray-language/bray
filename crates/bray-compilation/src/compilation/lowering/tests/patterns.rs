use bray_ir::{MirOperand, MirPatternPredicate, MirTerminatorKind};
use bray_symbols::TypeData;

use super::support::lowered_mir;
use crate::test_support::{compilation, source_function_lowering};

#[test]
fn literal_patterns_test_the_value_behind_a_borrow() {
    for (input, condition) in [
        ("&u64", "value matches 7"),
        ("&&mut u64", "value matches 7"),
        ("(&u64)?", "value matches ?7"),
        ("&u64", "value matches SEVEN"),
        ("(&u64, u64)", "value matches (7, 7)"),
        ("&[u64; 2]", "value matches [7, 7]"),
    ] {
        let source = format!(
            r#"
                module app;
                const SEVEN: u64 = 7;
                func inspect(pos value: {input}) -> bool {{
                    return {condition};
                }}
            "#
        );

        let compilation = compilation(&source);
        let lowered = source_function_lowering(&compilation, "inspect");

        assert!(!lowered.diagnostics().has_errors(), "{source}: {lowered:#?}");

        let values = compilation
            .semantic_value_store()
            .expect("fixture compilation must provide its semantic value store");

        let tested = lowered_mir(&lowered)
            .blocks()
            .iter()
            .filter_map(|block| match block.terminator().kind() {
                MirTerminatorKind::PatternBranch {
                    subject: MirOperand::Copy(place),
                    predicate: MirPatternPredicate::Literal(_) | MirPatternPredicate::Constant(_),
                    ..
                } => Some(place.ty()),
                _ => None,
            })
            .collect::<Vec<_>>();

        assert!(!tested.is_empty(), "fixture must test a literal: {source}");

        for ty in tested {
            assert!(
                matches!(values.type_data(ty), TypeData::Named { .. }),
                "{source}: {:?}",
                values.type_data(ty)
            );
        }
    }
}
