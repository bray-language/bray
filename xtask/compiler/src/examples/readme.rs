/// A command that a README shows, and what it prints there.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Step {
    /// The line of the command in the README.
    pub(super) line: usize,
    pub(super) command: String,
    pub(super) arguments: Vec<String>,
    /// The lines that the reader types while the program runs.
    pub(super) input: String,
    /// What the program prints, or `None` when the README shows only the command.
    pub(super) output: Option<String>,
}

/// Returns the commands in the `console` blocks of a README.
///
/// A line that begins with `$ bray` is a command, and the lines below it are its output. A line that begins with `> `
/// shows a prompt and what the reader types there.
pub(super) fn read_steps(text: &str) -> Result<Vec<Step>, String> {
    let mut steps = Vec::new();
    let mut lines = (1..).zip(text.lines());

    while let Some((start, line)) = lines.next() {
        if line != "```console" {
            continue;
        }

        let first = steps.len();

        loop {
            let (number, line) = lines
                .next()
                .ok_or_else(|| format!("the block in line {start} has no end"))?;

            if line == "```" {
                break;
            }

            if let Some(command) = line.strip_prefix("$ ") {
                steps.push(read_command(number, command)?);

                continue;
            }

            let Some(step) = steps[first..].last_mut() else {
                return Err(format!("line {number} must be a command, such as `$ bray run`"));
            };

            let output = step.output.get_or_insert_default();

            match line.strip_prefix("> ") {
                // The line end comes from the keyboard, so the program doesn't print it.
                Some(typed) => {
                    output.push_str("> ");
                    step.input.push_str(typed);
                    step.input.push('\n');
                }
                None => {
                    output.push_str(line);
                    output.push('\n');
                }
            }
        }
    }

    Ok(steps)
}

fn read_command(line: usize, text: &str) -> Result<Step, String> {
    let mut words = split_words(text).into_iter();

    match (words.next().as_deref(), words.next()) {
        (Some("bray"), Some(command)) => Ok(Step {
            line,
            command,
            arguments: words.collect(),
            input: String::new(),
            output: None,
        }),
        _ => Err(format!("line {line} must run a command of `bray`")),
    }
}

/// Splits a command at its spaces. Quotation marks keep an argument with spaces together, as in every shell.
fn split_words(text: &str) -> Vec<String> {
    let mut words = Vec::new();

    for (index, part) in text.split('"').enumerate() {
        if index % 2 == 1 {
            words.push(part.to_owned());
        } else {
            words.extend(part.split_whitespace().map(str::to_owned));
        }
    }

    words
}

#[cfg(test)]
mod tests {
    use super::{Step, read_steps};

    #[test]
    fn a_command_keeps_what_it_prints() {
        let steps = read_steps(concat!(
            "Run it:\n\n",
            "```console\n",
            "$ bray run -- \"1 + 2\" 3\n",
            "1 + 2 = 3\n\n",
            "3 = 3\n",
            "$ bray test\n",
            "```\n",
        ));

        assert_eq!(
            steps,
            Ok(vec![
                Step {
                    line: 4,
                    command: "run".to_owned(),
                    arguments: ["--", "1 + 2", "3"].map(str::to_owned).to_vec(),
                    input: String::new(),
                    output: Some("1 + 2 = 3\n\n3 = 3\n".to_owned()),
                },
                Step {
                    line: 8,
                    command: "test".to_owned(),
                    arguments: Vec::new(),
                    input: String::new(),
                    output: None,
                },
            ])
        );
    }

    #[test]
    fn a_line_after_a_prompt_is_typed_by_the_reader() {
        let steps = read_steps("```console\n$ bray run\nHello\n> look\nA beach\n> quit\nBye\n```\n")
            .expect("the block must be valid");

        assert_eq!(steps[0].input, "look\nquit\n");
        assert_eq!(steps[0].output.as_deref(), Some("Hello\n> A beach\n> Bye\n"));
    }

    #[test]
    fn a_block_without_a_command_is_an_error() {
        assert!(read_steps("```console\n$ ls\n```\n").is_err());
        assert!(read_steps("```console\nHello\n```\n").is_err());
        assert!(read_steps("```console\n$ bray run\n").is_err());
    }
}
