use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use bray_formatter::{FormatterConfiguration, format_text};
use subprocess::Exec;

use super::project::Project;

/// A program that never ends must not block the other steps and hide its own name. The slowest step waits four seconds
/// for its tasks.
pub(super) const TIMEOUT: Duration = Duration::from_secs(120);

/// A command that a reader runs at one point of a page, and what the page says about it.
pub(super) struct Check {
    /// The page and the line of the quoted output, or of the last code block when the page quotes nothing.
    pub(super) place: String,
    pub(super) project: Project,
    pub(super) command: &'static str,
    pub(super) expected: Expected,
    /// A file that the program writes, with its contents.
    pub(super) written: Option<(&'static str, String)>,
    /// A warning or a report that the page announces. Without one, a program must not cause any warning.
    pub(super) remark: Option<&'static str>,
}

pub(super) enum Expected {
    /// The command succeeds and prints exactly this.
    Output(String),
    /// The command succeeds, and this is the last thing that it prints.
    LastOutput(String),
    /// The command fails, and its messages have these parts in this order.
    Failure(Vec<String>),
    Success,
}

/// The programs that a reader has installed.
pub(super) struct Installation {
    pub(super) bray: PathBuf,
    pub(super) toolchain: PathBuf,
}

impl Installation {
    pub(super) fn command(&self, directory: &Path, command: &str) -> Exec {
        Exec::cmd(&self.bray)
            .cwd(directory)
            .arg("--toolchain-root")
            .arg(&self.toolchain)
            .arg(command)
    }
}

impl Check {
    /// Runs the command in a new project below `directory`. An error describes how the page differs from Bray.
    pub(super) fn run(&self, installation: &Installation, directory: &Path) -> Result<(), String> {
        let root = self.project.write(directory)?;
        let mut command = installation.command(&root, self.command);

        if self.command == "run" {
            command = command.arg("--").args(&self.project.arguments);
        }

        let output = xtask::validation_process::output(command, TIMEOUT).map_err(|failure| failure.to_string())?;

        let printed = readable(&output.stdout, &root);
        let messages = readable(&output.stderr, &root);
        let all = format!("{printed}{messages}");

        if let Expected::Failure(parts) = &self.expected {
            if output.status.success() {
                return Err(format!("bray {} must fail here, but it succeeds:\n{all}", self.command));
            }

            let mut rest = all.as_str();

            for part in parts {
                let Some((_, after)) = rest.split_once(without_durations(part).trim_end()) else {
                    return Err(different(part, &all));
                };

                rest = after;
            }

            return Ok(());
        }

        if !output.status.success() {
            return Err(format!("bray {} must succeed here, but it fails:\n{all}", self.command));
        }

        let expected = match self.remark {
            Some(remark) => messages.contains(remark),
            None => !messages.contains("warning"),
        };

        if !expected {
            let expected = self.remark.unwrap_or("no warning");

            return Err(format!("the page expects {expected}, and Bray says:\n{messages}"));
        }

        match &self.expected {
            Expected::Output(quoted) if printed.trim_start() != without_durations(quoted) => {
                return Err(different(quoted, &printed));
            }
            Expected::LastOutput(quoted)
                if !format!("\n{printed}").ends_with(&format!("\n{}", without_durations(quoted))) =>
            {
                return Err(different(quoted, &printed));
            }
            _ => {}
        }

        if let Some((file, quoted)) = &self.written {
            let path = root.join(file);
            let text = fs::read_to_string(&path).map_err(|error| xtask::workspace::io_error("read", &path, error))?;

            if text != *quoted {
                return Err(different(quoted, &text));
            }
        }

        self.check_format()
    }

    fn check_format(&self) -> Result<(), String> {
        for (path, source) in self.project.sources() {
            let formatted = format_text(source, &FormatterConfiguration::default())
                .map_err(|error| format!("could not format {path}: {error:?}"))?;

            if formatted.text() != source {
                let common = source
                    .lines()
                    .zip(formatted.text().lines())
                    .take_while(|(written, formatted)| written == formatted)
                    .count();

                return Err(format!(
                    "{path} is not formatted, and the formatter writes line {} like this:\n{}",
                    common + 1,
                    formatted.text().lines().nth(common).unwrap_or_default()
                ));
            }
        }

        Ok(())
    }
}

fn different(quoted: &str, actual: &str) -> String {
    format!("the page says:\n{}\n\nBray says:\n{}", quoted.trim_end(), actual.trim_end())
}

/// Returns an output as the guides quote it, without colors, without durations, and with paths that start at the
/// project.
fn readable(output: &[u8], root: &Path) -> String {
    let text = String::from_utf8_lossy(output).replace("\r\n", "\n");
    let mut plain = String::new();
    let mut rest = text.as_str();

    while let Some((before, sequence)) = rest.split_once("\x1b[") {
        plain.push_str(before);

        rest = sequence.split_once('m').map_or("", |(_, after)| after);
    }

    plain.push_str(rest);

    let root = format!("{}{}", root.display(), std::path::MAIN_SEPARATOR);

    without_durations(&plain.replace(&root, "").replace("src\\", "src/").replace("tests\\", "tests/"))
}

/// Removes the duration at the end of each line of a test report, because it's different each time.
fn without_durations(text: &str) -> String {
    text.split_inclusive('\n')
        .map(|line| {
            let report = line
                .trim_end()
                .strip_suffix(" ms")
                .and_then(|line| line.rsplit_once(' '))
                .filter(|(_, number)| number.parse::<f64>().is_ok());

            report.map_or_else(|| line.to_owned(), |(report, _)| format!("{}\n", report.trim_end()))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::readable;

    #[test]
    fn an_output_has_no_colors_durations_or_outer_folders() {
        let root = Path::new("home").join("deliveries");
        let file = root.join("src").join("main.bray");

        let output = format!(
            "\x1b[31merror\x1b[0m\nat {}:3:5\n   Passed   5.58 ms\nIt took 3 ms more\n",
            file.display()
        );

        assert_eq!(
            readable(output.as_bytes(), &root),
            "error\nat src/main.bray:3:5\n   Passed\nIt took 3 ms more\n"
        );
    }
}
