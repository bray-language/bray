use std::thread::Builder;

use bray_formatter::{FormatterConfiguration, format_text};

/// A chain makes the syntax tree as deep as it is long.
#[test]
fn the_longest_chains_format() {
    for (start, link, end, links) in [
        ("a", " + a", ";", 4_000),
        // Each link is a member and a call.
        ("a", ".next()", ";", 2_000),
        ("if a", " || a", " { b(); }", 4_000),
        ("if a { b(); }", " else if a { b(); }", "", 4_000),
    ] {
        let source = format!("module app;\n\nfunc run()\n{{\n    {start}{}{end}\n}}\n", link.repeat(links));

        // The main thread of a Windows program has no more than this.
        let formatted = Builder::new()
            .stack_size(1024 * 1024)
            .spawn(move || format_text(&source, &FormatterConfiguration::default()))
            .expect("a thread must start")
            .join()
            .expect("the longest chain must fit the stack")
            .expect("the longest chain must have no error");

        assert!(formatted.changed(), "the longest chain needs more than one line");
    }
}
