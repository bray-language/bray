//! Generates the grammar in the pages of the language specification from the EBNF files beside them.
//!
//! Each `ebnf` block of a page shows some rules of its grammar. The page decides which rules a block shows and in which
//! order, and the grammar decides how they read.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use crate::workspace;

const GRAMMARS: [GrammarPage; 2] = [
    GrammarPage {
        grammar: "docs/language/lexical-grammar.ebnf",
        page: "docs/language/lexical-grammar.md",
    },
    GrammarPage {
        grammar: "docs/language/syntax-grammar.ebnf",
        page: "docs/language/syntax-grammar.md",
    },
];

const BLOCK_START: &str = "```ebnf\n";
const BLOCK_END: &str = "```\n";

struct GrammarPage {
    grammar: &'static str,
    page: &'static str,
}

impl GrammarPage {
    /// Returns the page as it is and as the grammar generates it, both with LF line endings.
    fn read(&self, root: &Path) -> Result<(String, String), String> {
        let page = read(root, self.page)?;

        let generated = generate(&page, &read(root, self.grammar)?)
            .map_err(|problem| format!("{} and {}: {problem}", self.page, self.grammar))?;

        Ok((page, generated))
    }
}

/// Writes the grammar into the pages.
pub(crate) fn write(root: &Path) -> Result<(), String> {
    for grammar in &GRAMMARS {
        let (page, generated) = grammar.read(root)?;

        if page != generated {
            let path = root.join(grammar.page);

            fs::write(&path, generated).map_err(|error| workspace::io_error("write", &path, error))?;
        }
    }

    Ok(())
}

/// Fails when a page shows other rules than its grammar.
pub fn check(root: &Path) -> Result<(), String> {
    for grammar in &GRAMMARS {
        let (page, generated) = grammar.read(root)?;

        if page != generated {
            return Err(format!(
                "{} is not generated from {}. Run `cargo xtask style` to regenerate it.",
                grammar.page, grammar.grammar
            ));
        }
    }

    Ok(())
}

fn read(root: &Path, path: &str) -> Result<String, String> {
    let path = root.join(path);

    fs::read_to_string(&path)
        .map(|text| text.replace("\r\n", "\n"))
        .map_err(|error| workspace::io_error("read", &path, error))
}

fn generate(page: &str, grammar: &str) -> Result<String, String> {
    let mut remaining = rules(grammar)?.into_iter().collect::<BTreeMap<_, _>>();
    let mut blocks = page.split(BLOCK_START);
    let mut generated = blocks.next().unwrap_or_default().to_owned();

    for block in blocks {
        let (shown, prose) = block.split_once(BLOCK_END).ok_or("an `ebnf` block has no end")?;

        let texts = rules(shown)?
            .into_iter()
            .map(|(name, _)| {
                remaining
                    .remove(name)
                    .ok_or_else(|| format!("the page shows `{name}` twice, or the grammar has no such rule"))
            })
            .collect::<Result<Vec<_>, _>>()?;

        generated.push_str(BLOCK_START);
        generated.push_str(&texts.join("\n"));
        generated.push_str(BLOCK_END);
        generated.push_str(prose);
    }

    if remaining.is_empty() {
        return Ok(generated);
    }

    let names = remaining.keys().map(|name| format!("`{name}`")).collect::<Vec<_>>();

    Err(format!(
        "no `ebnf` block of the page shows {}. Add a line such as `name = ;` to the block where the rule belongs",
        names.join(", ")
    ))
}

/// Returns the name and the text of each rule. A rule starts with its name at the start of a line and ends with the
/// line that ends in `;`. Only blank lines and comments can stand between rules.
fn rules(text: &str) -> Result<Vec<(&str, &str)>, String> {
    let mut rules = Vec::new();
    let mut open = None;
    let mut in_comment = false;
    let mut end = 0;

    for line in text.split_inclusive('\n') {
        let start = end;

        end += line.len();

        if open.is_none() {
            in_comment |= line.starts_with("(*");

            if in_comment {
                in_comment = !line.trim_end().ends_with("*)");

                continue;
            }

            if line.trim().is_empty() {
                continue;
            }

            let name = rule_name(line).ok_or_else(|| format!("`{}` does not start a rule", line.trim_end()))?;

            open = Some((name, start));
        }

        if line.trim_end().ends_with(" ;")
            && let Some((name, start)) = open.take()
        {
            rules.push((name, &text[start..end]));
        }
    }

    match open {
        Some((name, _)) => Err(format!("the rule `{name}` has no end")),
        None => Ok(rules),
    }
}

fn rule_name(line: &str) -> Option<&str> {
    let (name, _) = line.split_once(" =")?;

    let is_name = !name.is_empty()
        && name
            .chars()
            .all(|character| character.is_ascii_lowercase() || character.is_ascii_digit() || character == '-');

    is_name.then_some(name)
}

#[cfg(test)]
mod tests {
    use super::generate;

    const GRAMMAR: &str = "\
(* A comment
   on two lines. *)

list =
    \"[\" { item \";\" } \"]\" ;

item =
      \"a\"
    | \";\" ;
";

    #[test]
    fn a_page_decides_the_place_of_a_rule_and_the_grammar_its_text() {
        let page = "# Items\n\n```ebnf\nitem =\n    \"b\" ;\n```\n\nText.\n\n```ebnf\nlist = ;\n```\n";

        assert_eq!(
            generate(page, GRAMMAR).as_deref(),
            Ok(
                "# Items\n\n```ebnf\nitem =\n      \"a\"\n    | \";\" ;\n```\n\nText.\n\n```ebnf\nlist =\n    \"[\" { item \";\" } \"]\" ;\n```\n"
            )
        );
    }

    #[test]
    fn a_page_shows_every_rule_of_its_grammar_once() {
        let missing = generate("```ebnf\nitem = ;\n```\n", GRAMMAR).expect_err("the page must show `list`");
        let unknown = generate("```ebnf\nother = ;\n```\n", GRAMMAR).expect_err("the grammar has no `other`");
        let twice = generate("```ebnf\nitem = ;\n\nitem = ;\n```\n", GRAMMAR).expect_err("the page repeats `item`");

        assert!(missing.contains("`list`"), "{missing}");
        assert!(unknown.contains("`other`"), "{unknown}");
        assert!(twice.contains("`item` twice"), "{twice}");
    }

    #[test]
    fn text_that_is_no_rule_is_an_error() {
        assert_eq!(
            generate("", "item =\n    \"a\"\n"),
            Err("the rule `item` has no end".to_owned())
        );

        assert_eq!(
            generate("```ebnf\nItem = ;\n```\n", ""),
            Err("`Item = ;` does not start a rule".to_owned())
        );
    }
}
