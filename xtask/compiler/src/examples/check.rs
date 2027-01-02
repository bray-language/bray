use std::collections::BTreeSet;
use std::fs;
use std::ops::Range;
use std::path::Path;

use bray_formatter::{FormatterConfiguration, format_text};
use serde::Deserialize;

use super::context::{OMISSION, Program, REJECTED, programs};
use crate::installation::{Installation, TIMEOUT};

/// Errors that come from what a fragment leaves out, so that they say nothing about the fragment.
const LEFT_OUT: [&str; 10] = [
    // Declarations, imports and native libraries.
    "binding_unresolved_name",
    "checking_implementation_not_imported",
    "checking_unavailable_native_link_input",
    // The rest of a trusted module.
    "declaration_trusted_module_without_trusted",
    // The result type of the function around a `try`.
    "checking_no_compatible_propagation_boundary",
    // The declaration of the type that an implementation is for. Its name is a generic parameter otherwise.
    "checking_finite_iterator_without_iterator",
    "checking_missing_trait_fulfillment",
    "checking_overlapping_implementation",
    "checking_undetermined_implementation_parameter",
    "checking_ungrouped_implementation_overloads",
];

/// Errors that an unknown name causes at the places where the fragment uses it.
const FOLLOWING: [&str; 5] = [
    "checking_binding_in_pattern_test",
    "checking_cannot_infer_expression_type",
    "checking_inapplicable_member",
    "checking_invalid_copy_contract",
    "checking_no_applicable_candidate",
];

/// Errors that come from the lines that three dots stand for.
const OMITTED: [&str; 3] = [
    "checking_callable_result_required",
    "checking_unresolved_finalization",
    "checking_unused_trusted_capability",
];

/// What the specification describes and Bray doesn't have yet, and the issue that adds it. An example with one of these
/// must fail until then.
const PLANNED: [(&str, &str); 2] = [
    ("std.process.start(", "BRA-196"),
    ("box[Heap]([", "BRA-1041"),
];

/// A `bray` code block of the documentation.
pub(super) struct Example {
    /// The page and the line of the example.
    pub(super) place: String,
    pub(super) code: String,
}

#[derive(Deserialize)]
struct Report {
    diagnostics: Vec<Diagnostic>,
}

#[derive(Deserialize)]
struct Diagnostic {
    code: u32,
    kind: String,
    severity: String,
    primary_span: Option<Span>,
    args: Vec<Argument>,
}

#[derive(Deserialize)]
struct Span {
    start: usize,
    end: usize,
}

#[derive(Deserialize)]
struct Argument {
    name: String,
    value: serde_json::Value,
}

impl Diagnostic {
    fn range(&self) -> Range<usize> {
        self.primary_span.as_ref().map_or(0..0, |span| span.start..span.end)
    }

    /// Whether the error comes from a declaration that an example leaves out. The standard library is always there, so a
    /// name in it must exist.
    fn is_left_out(&self, source: &str) -> bool {
        let before = &source[..self.range().start];

        let path = before
            .rfind(|character: char| !character.is_alphanumeric() && !matches!(character, '_' | '.'))
            .map_or(before, |end| &before[end + 1..]);

        LEFT_OUT.contains(&self.kind.as_str()) && !is_library_name(path)
    }

    /// Returns the module of the standard library that the program uses without importing it.
    fn missing_import(&self) -> Option<&str> {
        if self.kind != "binding_undeclared_dependency" {
            return None;
        }

        let name = self.args.iter().find(|argument| argument.name == "referenced_name")?;
        let module = name.value.get("value")?.as_str()?;

        is_library_name(module).then_some(module)
    }
}

impl Example {
    /// Checks the example in a new project in `directory`. An error describes everything that is wrong with it.
    pub(super) fn check(&self, installation: &Installation, directory: &Path) -> Result<(), String> {
        let result = self.check_programs(installation, directory);

        let Some((feature, issue)) = PLANNED.iter().find(|(feature, _)| self.code.contains(feature)) else {
            return result;
        };

        if result.is_ok() {
            return Err(format!("Bray has `{feature}` now, so {issue} no longer belongs in `PLANNED`"));
        }

        Ok(())
    }

    /// Checks every program that the example can be a part of, until one has no problem.
    fn check_programs(&self, installation: &Installation, directory: &Path) -> Result<(), String> {
        let mut fewest: Option<Vec<String>> = None;

        for program in programs(&self.code)? {
            let problems = program.problems(installation, directory)?;

            if problems.is_empty() {
                return program.check_format();
            }

            if fewest.as_ref().is_none_or(|fewest| problems.len() < fewest.len()) {
                fewest = Some(problems);
            }
        }

        Err(fewest.expect("every example that parses has a program").join("\n"))
    }
}

impl Program {
    fn problems(&self, installation: &Installation, directory: &Path) -> Result<Vec<String>, String> {
        let mut source = self.source.clone();

        let diagnostics = loop {
            let diagnostics = diagnostics(&source, installation, directory)?;

            let imports = diagnostics
                .iter()
                .filter_map(Diagnostic::missing_import)
                .map(|module| format!("using {module};\n"))
                .filter(|import| !source.contains(import))
                .collect::<BTreeSet<_>>();

            if imports.is_empty() {
                break diagnostics;
            }

            let module = source.find("module ").expect("every program declares its module");
            let end = module + source[module..].find(';').expect("a module declaration ends") + 1;

            source.insert_str(end, &format!("\n\n{}", imports.into_iter().collect::<String>()));
        };

        let lacks_bodies = self.lacks_bodies
            || diagnostics
                .iter()
                .any(|diagnostic| diagnostic.kind == "declaration_body_required");

        let lacks_names = diagnostics.iter().any(|diagnostic| diagnostic.is_left_out(&source));

        let marked = source
            .lines()
            .enumerate()
            .filter(|(_, text)| text.contains(REJECTED))
            .map(|(line, _)| line)
            .collect::<BTreeSet<_>>();

        let line_text = |line: usize| source.lines().nth(line).unwrap_or_default().trim();

        let mut problems = Vec::new();
        let mut rejected = BTreeSet::new();

        for diagnostic in diagnostics.iter().filter(|diagnostic| diagnostic.severity == "error") {
            let range = diagnostic.range();
            let first = source[..range.start].matches('\n').count();
            let last = first + source[range].matches('\n').count();

            // An unknown name on a rejected line hides the reason for the rejection.
            if let Some(line) = (first..=last).find(|line| marked.contains(line)) {
                rejected.insert(line);

                continue;
            }

            let kind = diagnostic.kind.as_str();

            let is_explained = lacks_bodies
                || diagnostic.is_left_out(&source)
                || (lacks_names && FOLLOWING.contains(&kind))
                || (OMITTED.contains(&kind) && source.contains(OMISSION))
                // A type that stands alone can also be one that no field can have.
                || (!self.is_verbatim && kind == "checking_invalid_stored_type");

            if !is_explained {
                problems.push(format!("E{} {kind} in `{}`", diagnostic.code, line_text(first)));
            }
        }

        problems.extend(
            marked
                .difference(&rejected)
                .map(|line| format!("Bray accepts `{}`", line_text(*line))),
        );

        Ok(problems)
    }

    fn check_format(&self) -> Result<(), String> {
        if !self.is_verbatim {
            return Ok(());
        }

        let formatted = format_text(&self.source, &FormatterConfiguration::default())
            .map_err(|error| format!("the example could not be formatted: {error:?}"))?;

        let first_difference = formatted
            .text()
            .lines()
            .zip(self.source.lines())
            .find(|(formatted, written)| formatted != written);

        match first_difference {
            Some((formatted, written)) => Err(format!(
                "the formatter writes `{}` and not `{}`",
                formatted.trim_end(),
                written.trim_end()
            )),
            None => Ok(()),
        }
    }
}

fn is_library_name(path: &str) -> bool {
    path.starts_with("core.") || path.starts_with("std.")
}

fn diagnostics(source: &str, installation: &Installation, directory: &Path) -> Result<Vec<Diagnostic>, String> {
    let (kind, output) = if source.contains("@test") {
        ("test", "executable")
    } else if source.contains("func main(") {
        ("executable", "executable")
    } else {
        ("library", "package_interface")
    };

    let is_trusted = source
        .lines()
        .any(|line| line.starts_with("trusted ") && line.contains("module "));

    let package = PACKAGE.replace("KIND", kind).replace("OUTPUT", output);

    write(directory, "src/example.bray", source)?;
    write(directory, "bray-package.json", &package)?;

    write(
        directory,
        "bray-workspace.json",
        &WORKSPACE.replace("TRUSTED", &is_trusted.to_string()),
    )?;

    let command =
        installation
            .command(directory, "--format")
            .args(["json", "--cpu-count", "1", "check", "--product", "example"]);

    let output = xtask::validation_process::output(command, TIMEOUT).map_err(|failure| failure.to_string())?;

    serde_json::from_slice::<Report>(&output.stdout)
        .map(|report| report.diagnostics)
        .map_err(|error| {
            format!(
                "Bray fails without a report: {error}\n{}",
                String::from_utf8_lossy(&output.stderr)
            )
        })
}

const PACKAGE: &str = r#"{
  "format": 1,
  "identity": "example",
  "version": { "workspace": true },
  "features": [],
  "source_roots": [{ "name": "main", "path": "src" }],
  "products": [
    {
      "name": "example",
      "kind": "KIND",
      "source_roots": ["main"],
      "dependencies": [],
      "outputs": ["OUTPUT"],
      "platform_services": []
    }
  ]
}
"#;

const WORKSPACE: &str = r#"{
  "format": 1,
  "package": { "version": "0.1.0" },
  "output_root": "build",
  "packages": [{ "path": ".", "role": "root", "trusted": TRUSTED, "features": [] }]
}
"#;

fn write(directory: &Path, file: &str, text: &str) -> Result<(), String> {
    let path = directory.join(file);
    let parent = path.parent().expect("a file of the project is below its root");

    fs::create_dir_all(parent).map_err(|error| xtask::workspace::io_error("create", parent, error))?;

    fs::write(&path, text).map_err(|error| xtask::workspace::io_error("write", &path, error))
}
