/// A `bray` code block of a page.
#[derive(Debug, Eq, PartialEq)]
pub(super) struct Block {
    /// The one-based line of its opening fence.
    pub(super) line: usize,
    pub(super) code: String,
}

/// Returns the `bray` code blocks of a Markdown page. A block in a list loses the indentation of the list.
pub(super) fn blocks(page: &str) -> Vec<Block> {
    let mut blocks = Vec::new();
    let mut open: Option<(&str, bool, Block)> = None;

    for (index, line) in page.lines().enumerate() {
        let text = line.trim_start();
        let indentation = &line[..line.len() - text.len()];

        match &mut open {
            None if text.starts_with("```") => {
                let block = Block { line: index + 1, code: String::new() };

                open = Some((indentation, text.trim_end() == "```bray", block));
            }
            None => {}
            Some(_) if text.trim_end() == "```" => {
                blocks.extend(open.take().filter(|(_, is_bray, _)| *is_bray).map(|(_, _, block)| block));
            }
            Some((indentation, _, block)) => {
                block.code.push_str(line.strip_prefix(*indentation).unwrap_or(line));
                block.code.push('\n');
            }
        }
    }

    blocks
}

#[cfg(test)]
mod tests {
    use super::{Block, blocks};

    #[test]
    fn a_block_keeps_its_own_indentation_and_loses_the_one_of_its_list() {
        let page =
            "Text\n\n```bray\nfunc main() {}\n```\n\n- Item:\n\n  ```bray\n  if a\n  {\n      b();\n\n  }\n  ```\n";

        assert_eq!(
            blocks(page),
            [
                Block { line: 3, code: "func main() {}\n".to_owned() },
                Block {
                    line: 9,
                    code: "if a\n{\n    b();\n\n}\n".to_owned()
                },
            ]
        );
    }

    #[test]
    fn other_code_blocks_are_ignored() {
        assert_eq!(blocks("```text\n```bray\n```\n\n```ebnf\na = b ;\n```\n"), []);
    }
}
