use bray_compiler_known::RepresentationRole;
use bray_ir::MirOperand;

use super::support::{lowered_mir, standard_text_compilation};

const DECLARATIONS: &str = r#"
    struct Pair { left: string; right: string; }

    struct Guarded { text: string; destruct() executes(total) {} }

    union Answer { Text(text: string); Number(number: u64); }

    func keep(pos text: string) {}

    func keep_both(pos left: string, pos right: string) {}

    func look(pos text: &string) {}

    func answer() -> Answer { return Answer.Text(text = "answer"); }
"#;

/// Returns how often the operations of `body` copy a text.
fn text_copies(function: &str) -> usize {
    let module = match function.starts_with("trusted") {
        true => "trusted module app;",
        false => "module app;",
    };

    let source = format!("{module}\n{DECLARATIONS}\n{function}");
    let compilation = standard_text_compilation(&[&source]);
    let errors = compilation.check_diagnostics();

    assert!(
        !errors.has_errors(),
        "{:#?}",
        errors.iter().map(bray_diagnostics::Diagnostic::kind).collect::<Vec<_>>()
    );

    let lowered = crate::test_support::source_function_lowering(&compilation, "body");
    let mir = lowered_mir(&lowered);
    let symbols = compilation.available_compiler_known_symbols();

    let values = compilation
        .semantic_value_store()
        .expect("fixture compilation must provide its semantic value store");

    let mut copies = 0;

    for operation in mir.operations() {
        operation.kind().for_each_operand(|operand| {
            copies += usize::from(matches!(
                operand,
                MirOperand::Copy(place)
                    if symbols.type_representation(values, place.ty()) == Some(RepresentationRole::String)
            ));
        });
    }

    copies
}

fn assert_takes_the_text(function: &str) {
    assert_eq!(text_copies(function), 0, "{function}");
}

fn assert_copies_the_text(function: &str) {
    assert_eq!(text_copies(function), 1, "{function}");
}

#[test]
fn the_last_copy_of_a_text_takes_it() {
    assert_takes_the_text("func body(pos text: string) { keep(text); }");
}

#[test]
fn a_returned_part_leaves_its_value() {
    assert_takes_the_text("func body(pos pair: Pair) -> string { return pair.left; }");

    assert_takes_the_text(
        "func body() -> string { match answer() { case Text(text = text) { return text; } case Number(number = _) { return \"\"; } } }",
    );

    assert_takes_the_text(
        "func body(pos value: string?) -> string { if let ?text = value { return text; } return \"\"; }",
    );
}

#[test]
fn a_text_that_is_used_again_stays() {
    assert_copies_the_text("func body(pos text: string) { keep(text); look(&text); }");
}

#[test]
fn a_loop_uses_a_text_from_outside_again() {
    assert_copies_the_text("func body(pos text: string) { let mut n: u64 = 0; while n < 2 { keep(text); n += 1; } }");
}

#[test]
fn only_the_last_of_several_copies_in_a_call_takes_the_text() {
    assert_eq!(text_copies("func body(pos text: string) { keep_both(text, text); }"), 1);
}

#[test]
fn a_text_stays_while_a_borrow_of_it_is_in_use() {
    assert_copies_the_text(
        "func body(pos text: string) -> usize { let bytes: &[u8] = text.as_bytes(); keep(text); return bytes.length(); }",
    );
}

#[test]
fn a_borrow_that_is_over_lets_the_text_leave() {
    assert_takes_the_text("func body(pos text: string) { look(&text); keep(text); }");
}

#[test]
fn a_trusted_body_keeps_what_it_borrowed() {
    // It could still hold a raw pointer that it made from the borrow.
    assert_copies_the_text("trusted func body(pos text: string) { look(&text); keep(text); }");
    assert_takes_the_text("trusted func body(pos text: string) { keep(text); }");
}

#[test]
fn a_part_of_a_value_with_a_destructor_stays() {
    assert_copies_the_text("func body(pos guarded: Guarded) { keep(guarded.text); }");
}

#[test]
fn a_text_behind_a_borrow_stays() {
    assert_copies_the_text("func body(pos pair: &Pair) { keep(pair.left); }");
}
