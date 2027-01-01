//! Generates the table of Bray Enhancement Proposals in `beps/README.md` from the metadata of the proposals.

use std::fs;
use std::path::Path;

use crate::workspace;

const DIRECTORY: &str = "beps";
const INDEX: &str = "beps/README.md";
const TABLE_START: &str = "| BEP | Title | Type | Status |\n| --- | --- | --- | --- |\n";

/// Writes the table into the index.
pub(crate) fn write(root: &Path) -> Result<(), String> {
    let (index, generated) = read_index(root)?;

    if index == generated {
        return Ok(());
    }

    let path = root.join(INDEX);

    fs::write(&path, generated).map_err(|error| workspace::io_error("write", &path, error))
}

/// Fails when the table differs from the metadata of the proposals.
pub fn check(root: &Path) -> Result<(), String> {
    let (index, generated) = read_index(root)?;

    if index == generated {
        return Ok(());
    }

    Err(format!(
        "{INDEX} does not match the metadata of the proposals. Run `cargo xtask style` to regenerate it."
    ))
}

/// Returns the index as it is and as the proposals generate it, both with LF line endings.
fn read_index(root: &Path) -> Result<(String, String), String> {
    let directory = root.join(DIRECTORY);
    let entries = fs::read_dir(&directory).map_err(|error| workspace::io_error("read", &directory, error))?;
    let mut proposals = Vec::new();

    for entry in entries {
        let name = entry
            .map_err(|error| workspace::io_error("read", &directory, error))?
            .file_name();

        let Some(file) = name.to_str().filter(|name| is_numbered(name)) else {
            continue;
        };

        let text = read(&directory.join(file))?;

        proposals.push(Proposal::parse(file, &text).map_err(|problem| format!("{DIRECTORY}/{file}: {problem}"))?);
    }

    let index = read(&root.join(INDEX))?;
    let generated = generate(&index, proposals).map_err(|problem| format!("{INDEX}: {problem}"))?;

    Ok((index, generated))
}

/// A submission without a number is `bep-0000.md` and doesn't belong in the index.
fn is_numbered(file: &str) -> bool {
    file.starts_with("bep-") && file.ends_with(".md") && file != "bep-0000.md"
}

fn read(path: &Path) -> Result<String, String> {
    fs::read_to_string(path)
        .map(|text| text.replace("\r\n", "\n"))
        .map_err(|error| workspace::io_error("read", path, error))
}

struct Proposal {
    number: u32,
    row: String,
}

impl Proposal {
    fn parse(file: &str, text: &str) -> Result<Self, String> {
        let (metadata, _) = text
            .strip_prefix("---\n")
            .and_then(|text| text.split_once("\n---\n"))
            .ok_or("the file does not start with metadata between `---` lines")?;

        let field = |name: &str| {
            metadata
                .lines()
                .filter_map(|line| line.split_once(": "))
                .find_map(|(key, value)| (key == name).then(|| value.trim().trim_matches('"')))
                .ok_or_else(|| format!("the metadata has no `{name}`"))
        };

        let number = field("bep")?
            .parse()
            .map_err(|error| format!("`bep` is not the number of the proposal: {error}"))?;

        if file != format!("bep-{number:04}.md") {
            return Err(format!("the file name does not match the number {number}"));
        }

        let row = format!(
            "| [{number}]({file}) | {} | {} | {} |\n",
            field("title")?,
            field("type")?,
            field("status")?
        );

        Ok(Self { number, row })
    }
}

fn generate(index: &str, mut proposals: Vec<Proposal>) -> Result<String, String> {
    let (before, table) = index
        .split_once(TABLE_START)
        .ok_or("the table with the columns BEP, Title, Type and Status is missing")?;

    let rows = table
        .split_inclusive('\n')
        .take_while(|line| line.starts_with('|'))
        .map(str::len)
        .sum::<usize>();

    proposals.sort_by_key(|proposal| proposal.number);

    let generated = proposals.iter().map(|proposal| proposal.row.as_str()).collect::<String>();

    Ok(format!("{before}{TABLE_START}{generated}{}", &table[rows..]))
}

#[cfg(test)]
mod tests {
    use super::{Proposal, TABLE_START, generate, is_numbered};

    fn proposal(file: &str, metadata: &str) -> Result<Proposal, String> {
        Proposal::parse(file, &format!("---\n{metadata}\n---\n\n# A proposal\n\nstatus: Wrong\n"))
    }

    fn valid(number: u32, status: &str) -> Proposal {
        proposal(
            &format!("bep-{number:04}.md"),
            &format!("bep: {number}\ntitle: \"Title: {number}\"\ntype: Technical\nstatus: {status}"),
        )
        .expect("the metadata should be valid")
    }

    #[test]
    fn the_table_lists_the_proposals_by_number() {
        let index = format!("# Index\n\n{TABLE_START}| [1](bep-0001.md) | Old | Process | Draft |\n\nText.\n");

        assert_eq!(
            generate(&index, vec![valid(10, "Draft"), valid(2, "Accepted")]),
            Ok(format!(
                "# Index\n\n{TABLE_START}| [2](bep-0002.md) | Title: 2 | Technical | Accepted |\n| [10](bep-0010.md) | Title: 10 | Technical | Draft |\n\nText.\n"
            ))
        );
    }

    #[test]
    fn an_index_without_the_table_is_an_error() {
        assert!(generate("# Index\n", Vec::new()).is_err());
    }

    #[test]
    fn metadata_names_the_number_of_the_file_and_every_column() {
        let error = |file, metadata| proposal(file, metadata).err().unwrap_or_default();

        assert!(error("bep-0002.md", "bep: 3\ntitle: A\ntype: Process\nstatus: Draft").contains("number 3"));
        assert!(error("bep-0002.md", "bep: null\ntitle: A\ntype: Process\nstatus: Draft").contains("`bep`"));
        assert!(error("bep-0002.md", "bep: 2\ntitle: A\ntype: Process").contains("`status`"));
    }

    #[test]
    fn only_numbered_proposals_belong_in_the_index() {
        assert!(is_numbered("bep-0001.md"));

        for file in ["bep-0000.md", "template.md", "README.md", "submit-a-bep.md"] {
            assert!(!is_numbered(file), "{file}");
        }
    }
}
