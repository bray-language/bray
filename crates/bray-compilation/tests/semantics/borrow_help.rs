//! What the error about a borrow of ended storage says about the call that may keep the borrow.

use bray_diagnostics::{DiagnosticKind, DiagnosticNoteKind, DiagnosticRelatedLocationKind};

use crate::test_support::compilation;

const DECLARATIONS: &str = r"
    module app;

    struct Table { names: [string; 2]; }

    struct Reader { mut bytes: &[u8]; mut position: usize; }

    func find(pos table: &Table, key: &string) -> &string { return &table.names[0]; }

    func find_own(pos table: &Table, key: &string) -> &string borrows(table) { return &table.names[0]; }

    func same_text(pos text: &string) -> &string { return text; }

    func use_text(pos text: &string) -> usize { return 1; }

    func skip(pos reader: &mut Reader, word: &[u8]) { reader.position = word.length(); }

    func skip_own(pos reader: &mut Reader, word: &[u8]) writes(reader.position) { reader.position = word.length(); }
";

/// Returns the kind and the notes of each error of a program with this function, and the call that it points to.
fn help(function: &str) -> Vec<(DiagnosticKind, Vec<DiagnosticNoteKind>, Option<String>)> {
    let source = format!("{DECLARATIONS}{function}");
    let compilation = compilation(&source);

    compilation
        .check_diagnostics()
        .errors()
        .map(|error| {
            let call = error
                .related_locations()
                .iter()
                .find(|location| location.kind() == DiagnosticRelatedLocationKind::CallKeepsBorrow)
                .map(|location| {
                    compilation
                        .text_span(location.span())
                        .range()
                        .slice_str(&source)
                        .expect("the call lies in the test source")
                        .to_owned()
                });

            (error.kind(), error.notes().iter().map(|note| note.kind()).collect(), call)
        })
        .collect()
}

#[test]
fn a_call_that_may_keep_a_borrow_is_named_with_the_clause_that_limits_it() {
    for (function, note, call) in [
        (
            "func first(pos table: &Table) -> &string { let key: string = \"a\"; return find(table, key = &key); }",
            DiagnosticNoteKind::LimitResultBorrows,
            Some("find(table, key = &key)"),
        ),
        (
            "func read(pos reader: &mut Reader) { let word: [u8; 2] = [1, 2]; skip(reader, word = &word[..]); }",
            DiagnosticNoteKind::LimitWrittenStorage,
            Some("skip(reader, word = &word[..])"),
        ),
        (
            "func later(pos table: &Table) -> usize
             {
                 let found = { let key: string = \"a\"; yield find(table, key = &key); };

                 return use_text(found);
             }",
            DiagnosticNoteKind::LimitResultBorrows,
            Some("find(table, key = &key)"),
        ),
        (
            "func only() -> &string { let key: string = \"a\"; return same_text(&key); }",
            DiagnosticNoteKind::EscapingStorageDependencyResolution,
            None,
        ),
        (
            "func used(pos table: &Table) -> &string { let key: string = \"a\"; _ = find(table, key = &key); return &key; }",
            DiagnosticNoteKind::EscapingStorageDependencyResolution,
            None,
        ),
        (
            "func own() -> &i32 { let value = 1; return &value; }",
            DiagnosticNoteKind::EscapingStorageDependencyResolution,
            None,
        ),
    ] {
        assert_eq!(
            help(function),
            [(
                DiagnosticKind::CheckingEscapingStorageDependency,
                vec![note],
                call.map(str::to_owned)
            )],
            "{function}"
        );
    }
}

#[test]
fn a_call_whose_declaration_has_the_clause_keeps_no_other_borrow() {
    for function in [
        "func first(pos table: &Table) -> &string { let key: string = \"a\"; return find_own(table, key = &key); }",
        "func read(pos reader: &mut Reader) { let word: [u8; 2] = [1, 2]; skip_own(reader, word = &word[..]); }",
    ] {
        assert_eq!(help(function), [], "{function}");
    }
}
