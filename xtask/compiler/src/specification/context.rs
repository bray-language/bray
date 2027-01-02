use bray_diagnostics::DiagnosticKind;
use bray_formatter::{FormatTextError, FormatterConfiguration, format_text};

/// The comment that marks a line which Bray must reject.
pub(super) const REJECTED: &str = "// rejected";

/// The comment that stands for the lines that an example leaves out.
pub(super) const OMISSION: &str = "// ...";

/// A program in which an example stands at a place that its syntax allows.
#[derive(Debug)]
pub(super) struct Program {
    pub(super) source: String,
    /// Whether the program has the lines of the example as they are, so that their format counts.
    pub(super) is_verbatim: bool,
    /// Whether the example lists declarations without their bodies, and each of them got an empty one.
    pub(super) lacks_bodies: bool,
}

/// The lines around an example, and how deep the example is indented between them.
const PLACES: [(&str, &str, usize); 10] = [
    ("", "", 0),
    ("func example()\n{\n", "}\n", 4),
    ("func example()\n{\n    while repeats\n    {\n", "    }\n}\n", 8),
    ("func example()\n{\n    let result =\n    {\n", "    };\n}\n", 8),
    ("trait Example\n{\n", "}\n", 4),
    ("struct Example\n{\n", "}\n", 4),
    ("struct Example {}\n\nimpl Example\n{\n", "}\n", 4),
    ("union Example\n{\n", "}\n", 4),
    ("func example()\n{\n    match subject\n    {\n", "    }\n}\n", 8),
    ("func example()\n", "{\n    // ...\n}\n", 4),
];

/// What stands before and after an example that is a part of a statement or a declaration.
const PARTS: [(&str, &str); 5] = [
    ("func example()\n{\n    _ = ", ";\n}\n"),
    ("struct Example\n{\n    value: ", ";\n}\n"),
    ("impl ", "\n{\n}\n"),
    ("struct Example {}\n\nimpl Example(", ")\n{\n}\n"),
    ("func example<T>()\n    with(", ")\n{\n}\n"),
];

/// How each line of an example, with the indented lines below it, becomes a statement or a declaration of its own, and
/// what stands around them. `#` stands for a number.
const LINES: [(&str, &str, &str, &str); 5] = [
    ("func example()\n{\n", "    _ = ", ";", "}\n"),
    ("func example()\n{\n", "    _ = values[", "];", "}\n"),
    ("struct Example\n{\n", "    value#: ", ";", "}\n"),
    (
        "func example()\n{\n    match subject\n    {\n",
        "        case ",
        " {}",
        "    }\n}\n",
    ),
    ("", "impl ", " {}", ""),
];

/// The words that stand before the name of a declaration.
const DECLARING: [&str; 7] = ["struct", "union", "trait", "func", "predicate", "callable", "const"];

/// Returns the programs that an example can be a part of, the most likely one first. An error says why there is none.
pub(super) fn programs(code: &str) -> Result<Vec<Program>, String> {
    let error = match parsed(code) {
        Ok(found) => return Ok(found),
        Err(error) => error,
    };

    // Three dots stand for lines that the example leaves out. A comment can stand wherever they do.
    let code = commented_omissions(code);

    if let Ok(found) = parsed(&code) {
        return Ok(found);
    }

    without_rejected_syntax(&code).ok_or_else(|| format!("the example does not parse: {error}"))
}

/// Returns the programs without the marked lines that are rejected because of their syntax. Every other marked line
/// stays.
fn without_rejected_syntax(code: &str) -> Option<Vec<Program>> {
    let lines = code.split_inclusive('\n').collect::<Vec<_>>();
    let mut kept = lines.iter().map(|line| !line.contains(REJECTED)).collect::<Vec<_>>();

    let programs = |kept: &[bool]| {
        let code = lines
            .iter()
            .zip(kept)
            .filter_map(|(line, is_kept)| is_kept.then_some(*line))
            .collect::<String>();

        parsed(&code).ok()
    };

    let mut found = programs(&kept)?;

    for line in 0..lines.len() {
        if kept[line] {
            continue;
        }

        kept[line] = true;

        match programs(&kept) {
            Some(more) => found = more,
            None => kept[line] = false,
        }
    }

    for program in &mut found {
        program.is_verbatim = false;
    }

    Some(found)
}

/// Returns the programs in which the example parses, or the first syntax error in the most likely one.
fn parsed(code: &str) -> Result<Vec<Program>, String> {
    let verbatim = PLACES
        .iter()
        .map(|(before, after, depth)| format!("{before}{}{after}", indented(code, *depth)))
        .chain(items_before_statements(code))
        .map(|source| (source, true));

    let parts = PARTS
        .iter()
        .map(|(before, after)| format!("{before}{}{after}", code.trim_end()))
        .chain(
            LINES
                .iter()
                .map(|(before, start, end, after)| format!("{before}{}{after}", completed_lines(code, start, end))),
        )
        .map(|source| (source, false));

    let function = if code.contains("await ") {
        "async func example"
    } else if code.contains("uses(") {
        "trusted func example"
    } else {
        "func example"
    };

    let sources = verbatim
        .chain(parts)
        .map(|(source, is_verbatim)| (with_module(&source.replace("func example", function)), is_verbatim))
        .collect::<Vec<_>>();

    let complete = sources
        .iter()
        .filter(|(source, _)| syntax_error(source).is_none())
        .map(|(source, is_verbatim)| Program {
            source: source.clone(),
            is_verbatim: *is_verbatim,
            lacks_bodies: false,
        })
        .collect::<Vec<_>>();

    if !complete.is_empty() {
        return Ok(complete);
    }

    let completed = sources
        .iter()
        .filter_map(|(source, _)| with_missing_bodies(source))
        .map(|source| Program { source, is_verbatim: false, lacks_bodies: true })
        .collect::<Vec<_>>();

    if completed.is_empty() {
        let (source, _) = &sources[0];

        let (kind, position) = syntax_error(source).expect("no source of the example parses");

        let line = source[..position].matches('\n').count();

        return Err(format!("{kind:?} in `{}`", source.lines().nth(line).unwrap_or_default().trim()));
    }

    Ok(completed)
}

/// Returns the kind and the place of the first syntax error.
fn syntax_error(source: &str) -> Option<(DiagnosticKind, usize)> {
    let error = format_text(source, &FormatterConfiguration::default()).err()?;

    let FormatTextError::SyntaxErrors(errors) = error else {
        panic!("an example of a few lines can be formatted: {error:?}");
    };

    let (_, diagnostics) = errors.into_parts();

    let first = diagnostics.iter().next().expect("a syntax error has a diagnostic");

    let position = first
        .primary_span()
        .and_then(|span| span.text())
        .and_then(|span| span.range().to_usize_range())
        .map_or(source.len(), |range| range.start);

    Some((first.kind(), position))
}

/// Gives a body to each declaration without one. The specification lists built-in declarations like that, also where
/// the syntax of a program needs a body.
fn with_missing_bodies(source: &str) -> Option<String> {
    let mut source = source.to_owned();
    let mut completed = 0;

    while let Some((kind, position)) = syntax_error(&source) {
        if kind != DiagnosticKind::SyntaxExpectedToken || position < completed {
            return None;
        }

        let end = position + usize::from(source[position..].starts_with(';'));

        source.replace_range(position..end, "{}\n");
        completed = position + "{}".len();
    }

    Some(source)
}

/// A declaration of an example, which later examples of the same page can use.
#[derive(Clone, Debug)]
pub(super) struct Declaration {
    pub(super) name: String,
    pub(super) source: String,
}

/// Returns the declarations of an example that have a name.
pub(super) fn declarations(code: &str) -> Vec<Declaration> {
    paragraphs(&commented_omissions(code))
        .into_iter()
        .filter_map(|paragraph| {
            let name = declared_name(&paragraph).filter(|_| !paragraph.contains(REJECTED))?;
            let program = with_missing_bodies(&with_module(&paragraph))?;
            let (_, source) = program.split_once("module example;\n\n")?;

            Some(Declaration { name, source: source.to_owned() })
        })
        .collect()
}

fn declared_name(item: &str) -> Option<String> {
    let line = item.lines().find(|line| !line.starts_with(['@', '/', ' ', '(', ')']))?;
    let mut words = line.split(|character: char| !character.is_alphanumeric() && character != '_');

    words.find(|word| DECLARING.contains(word))?;

    words.next().filter(|name| !name.is_empty()).map(str::to_owned)
}

/// Puts the statements of an example into a function below its declarations.
fn items_before_statements(code: &str) -> Option<String> {
    let mut items = Vec::new();
    let mut statements = Vec::new();

    for paragraph in paragraphs(code) {
        if syntax_error(&with_module(&paragraph)).is_none() {
            items.push(paragraph);
        } else {
            statements.push(indented(&paragraph, 4));
        }
    }

    let is_mixed = !items.is_empty() && !statements.is_empty();

    is_mixed.then(|| format!("{}\nfunc example()\n{{\n{}}}\n", items.join("\n"), statements.join("\n")))
}

/// Splits an example at the empty lines that stand between its outermost lines.
fn paragraphs(code: &str) -> Vec<String> {
    let mut paragraphs = vec![String::new()];
    let mut after_empty_line = false;

    for line in code.lines() {
        if line.is_empty() {
            after_empty_line = true;

            continue;
        }

        if after_empty_line && !line.starts_with([' ', '{', '}', ')', ']']) {
            paragraphs.push(String::new());
        } else if after_empty_line {
            push_to_last(&mut paragraphs, "\n");
        }

        after_empty_line = false;

        push_to_last(&mut paragraphs, line);
        push_to_last(&mut paragraphs, "\n");
    }

    paragraphs
}

fn push_to_last(paragraphs: &mut [String], text: &str) {
    paragraphs.last_mut().expect("there is always a paragraph").push_str(text);
}

/// Puts `start` before each line that is not indented, and `end` after the last line that belongs to it.
fn completed_lines(code: &str, start: &str, end: &str) -> String {
    let mut completed = String::new();
    let mut lines = code.lines().enumerate().peekable();

    while let Some((index, line)) = lines.next() {
        let (text, comment) = line.find("//").map_or((line, ""), |comment| line.split_at(comment));

        if !line.starts_with(' ') && !text.trim().is_empty() {
            completed.push_str(&start.replace('#', &index.to_string()));
        }

        completed.push_str(text.trim_end());

        let is_last = lines.peek().is_none_or(|(_, next)| !next.starts_with(' '));

        if is_last && !text.trim().is_empty() {
            completed.push_str(end);
        }

        completed.push(' ');
        completed.push_str(comment);
        completed.push('\n');
    }

    completed
}

fn commented_omissions(code: &str) -> String {
    code.split_inclusive('\n')
        .map(|line| {
            if line.trim() == "..." {
                line.replace("...", OMISSION)
            } else {
                line.to_owned()
            }
        })
        .collect()
}

fn indented(code: &str, depth: usize) -> String {
    code.split_inclusive('\n')
        .map(|line| {
            if line.trim().is_empty() {
                line.to_owned()
            } else {
                format!("{:depth$}{line}", "")
            }
        })
        .collect()
}

/// Adds the module declaration that an example leaves out.
fn with_module(code: &str) -> String {
    let declares_module = code.lines().any(|line| {
        line.trim_end().ends_with(';')
            && !line.trim_start().starts_with("//")
            && line.split_whitespace().any(|word| word == "module")
    });

    if declares_module {
        return code.to_owned();
    }

    let is_trusted = code
        .split(|character: char| !character.is_alphanumeric())
        .any(|word| word == "trusted");

    let trusted = if is_trusted {
        "trusted "
    } else {
        ""
    };

    format!("{trusted}module example;\n\n{code}")
}

#[cfg(test)]
mod tests {
    use super::{Program, declarations, programs};

    fn sources(code: &str) -> Vec<String> {
        programs(code)
            .expect("the example should parse")
            .into_iter()
            .map(|program| program.source)
            .collect()
    }

    #[test]
    fn a_statement_stands_in_a_function() {
        assert_eq!(
            sources("let count = 1;\n").first().map(String::as_str),
            Some("module example;\n\nfunc example()\n{\n    let count = 1;\n}\n")
        );
    }

    #[test]
    fn statements_stand_below_the_declarations_of_the_same_example() {
        assert_eq!(
            sources("struct Point {}\n\nlet point = Point {};\n"),
            ["module example;\n\nstruct Point {}\n\nfunc example()\n{\n    let point = Point {};\n}\n"]
        );
    }

    #[test]
    fn each_line_can_be_a_type_of_its_own() {
        assert_eq!(
            sources("&mut T\nbox[Heap] T // owned\n"),
            ["module example;\n\nstruct Example\n{\n    value0: &mut T; \n    value1: box[Heap] T; // owned\n}\n"]
        );
    }

    #[test]
    fn a_declaration_without_a_body_gets_an_empty_one() {
        let programs =
            programs("impl Buffer\n{\n    construct empty() -> Self;\n}\n").expect("the example should parse");

        assert!(
            matches!(programs.as_slice(), [Program { source, lacks_bodies: true, .. }] if source.contains("-> Self{}")),
            "{programs:?}"
        );
    }

    #[test]
    fn a_line_with_a_syntax_error_must_be_marked_as_rejected() {
        let code = "module net\n{\n    module net.tests;MARK\n}\n";

        assert!(programs(&code.replace("MARK", "")).is_err());

        assert!(
            sources(&code.replace("MARK", " // rejected"))
                .iter()
                .all(|source| !source.contains("tests"))
        );
    }

    #[test]
    fn a_marked_line_that_parses_stays() {
        let code = "let sum = 1 +; // rejected\nlet text: Text = 1; // rejected\n";

        assert!(
            sources(code)
                .iter()
                .all(|source| source.contains("let text") && !source.contains("let sum"))
        );
    }

    #[test]
    fn later_examples_can_use_the_declarations_that_have_a_name() {
        let code = "struct Point {}\n\nfunc show(pos point: Point);\n\nimpl Point {}\n\nlet point = Point {};\n";

        let found = declarations(code)
            .into_iter()
            .map(|declaration| (declaration.name, declaration.source))
            .collect::<Vec<_>>();

        assert_eq!(
            found,
            [
                ("Point".to_owned(), "struct Point {}\n".to_owned()),
                ("show".to_owned(), "func show(pos point: Point);\n".to_owned()),
            ]
        );
    }

    #[test]
    fn a_rejected_declaration_is_not_for_later_examples() {
        assert!(declarations("func broken() -> Missing {} // rejected\n").is_empty());
    }
}
