use super::check::{Check, Expected};
use super::project::Project;
use super::source::Source;

/// Follows one page of a guide from its first code block to its last one.
pub(super) struct Lesson {
    page: String,
    blocks: std::vec::IntoIter<Block>,
    line: usize,
    checks: Vec<Check>,
}

struct Block {
    language: String,
    text: String,
    line: usize,
}

impl Lesson {
    pub(super) fn new(page: &str, text: &str) -> Self {
        Self {
            page: page.to_owned(),
            blocks: blocks(text).into_iter(),
            line: 0,
            checks: Vec::new(),
        }
    }

    /// Returns where the lesson is now.
    pub(super) fn place(&self) -> String {
        format!("{}:{}", self.page, self.line)
    }

    /// Returns the checks of the page, which must have no more code blocks.
    pub(super) fn finish(mut self) -> Result<Vec<Check>, String> {
        match self.blocks.next() {
            None => Ok(self.checks),
            Some(block) => Err(format!("{}:{}: nothing checks this code block", self.page, block.line)),
        }
    }

    /// Takes the next block, which is Bray code.
    pub(super) fn bray(&mut self) -> Result<String, String> {
        self.next("bray")
    }

    /// Takes the next block, which is a part of a JSON file.
    pub(super) fn json(&mut self) -> Result<String, String> {
        self.next("json")
    }

    /// Takes the next block, which is an output or a text file.
    pub(super) fn text(&mut self) -> Result<String, String> {
        self.next("text")
    }

    fn next(&mut self, language: &str) -> Result<String, String> {
        let block = self.blocks.next().ok_or("the page has no more code blocks")?;

        self.line = block.line;

        if block.language == language {
            Ok(block.text)
        } else {
            Err(format!("a `{language}` block is expected here, and not `{}`", block.language))
        }
    }

    /// Takes a listing of a whole file, which must match the file that the reader has by now.
    pub(super) fn shows(&mut self, source: &Source) -> Result<(), String> {
        let listing = self.bray()?;

        if listing == source.text() {
            Ok(())
        } else {
            Err(format!(
                "the page shows another file than its steps produce. They produce:\n{}",
                source.text()
            ))
        }
    }

    /// Takes a block that only repeats code of the project, whatever its indentation is.
    pub(super) fn repeats(&mut self, project: &Project) -> Result<(), String> {
        let block = self.bray()?;
        let words = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
        let repeated = words(&block);

        if project.sources().any(|(_, source)| words(source).contains(&repeated)) {
            Ok(())
        } else {
            Err("the program doesn't contain this code".to_owned())
        }
    }

    /// The program prints exactly the next block.
    pub(super) fn prints(&mut self, project: &Project) -> Result<(), String> {
        let output = self.text()?;

        self.check(project, "run", Expected::Output(output));

        Ok(())
    }

    /// The next block is the end of what the program prints.
    pub(super) fn adds(&mut self, project: &Project) -> Result<(), String> {
        let output = self.text()?;

        self.check(project, "run", Expected::LastOutput(output));

        Ok(())
    }

    /// The next block is the error that `bray check` reports.
    pub(super) fn rejects(&mut self, project: &Project) -> Result<(), String> {
        let error = self.text()?;

        self.refuses(project, &error);

        Ok(())
    }

    /// The next block is the error that `bray test` reports, because the tests can't be compiled.
    pub(super) fn rejects_tests(&mut self, project: &Project) -> Result<(), String> {
        let error = self.text()?;

        self.check(project, "test", Expected::Failure(vec![error]));

        Ok(())
    }

    /// The next block is the message with which the program stops.
    pub(super) fn stops(&mut self, project: &Project) -> Result<(), String> {
        let message = self.text()?;

        self.panics(project, &message);

        Ok(())
    }

    /// The program stops with a message that the page describes only in its text.
    pub(super) fn panics(&mut self, project: &Project, message: &str) {
        self.check(project, "run", Expected::Failure(vec![message.to_owned()]));
    }

    /// The program ends with a line that the page describes only in its text, or the solution of an exercise does.
    pub(super) fn answers(&mut self, project: &Project, line: &str) {
        self.check(project, "run", Expected::LastOutput(format!("{line}\n")));
    }

    /// Bray accepts the program.
    pub(super) fn accepts(&mut self, project: &Project) {
        self.check(project, "check", Expected::Success);
    }

    /// Bray rejects the program with an error that the page describes only in its text.
    pub(super) fn refuses(&mut self, project: &Project, error: &str) {
        self.check(project, "check", Expected::Failure(vec![error.to_owned()]));
    }

    pub(super) fn check(&mut self, project: &Project, command: &'static str, expected: Expected) {
        self.checks.push(Check {
            place: self.place(),
            project: project.clone(),
            command,
            expected,
            written: None,
            remark: None,
        });
    }

    /// The program of the last check also writes a file, and the next block shows it.
    pub(super) fn writes(&mut self, file: &'static str) -> Result<(), String> {
        let contents = self.text()?;

        self.leaves(file, &contents);

        Ok(())
    }

    /// The program of the last check also writes a file with these contents.
    pub(super) fn leaves(&mut self, file: &'static str, contents: &str) {
        self.last_check().written = Some((file, contents.to_owned()));
    }

    /// The program of the last check also causes a warning or a report with these words.
    pub(super) fn remarks(&mut self, remark: &'static str) {
        self.last_check().remark = Some(remark);
    }

    fn last_check(&mut self) -> &mut Check {
        self.checks.last_mut().expect("a check comes before what else it does")
    }

    /// The next block is the report of tests that pass.
    pub(super) fn tests(&mut self, project: &Project) -> Result<(), String> {
        let report = self.text()?;

        self.check(project, "test", Expected::Output(report));

        Ok(())
    }

    /// The next block is the report of tests of which one fails. Bray gives the reason above the last line.
    pub(super) fn fails(&mut self, project: &Project, reason: &str) -> Result<(), String> {
        let report = self.text()?;

        let (tests, result) = report
            .trim_end()
            .rsplit_once('\n')
            .ok_or("the report of a test has more than one line")?;

        let parts = [tests, reason, result].map(str::to_owned).to_vec();

        self.check(project, "test", Expected::Failure(parts));

        Ok(())
    }

    /// A test fails for this reason, and the page doesn't show the report.
    pub(super) fn fails_tests(&mut self, project: &Project, reason: &str) {
        self.check(project, "test", Expected::Failure(vec![reason.to_owned()]));
    }

    /// The tests pass, and the page doesn't show their report.
    pub(super) fn passes(&mut self, project: &Project) {
        self.check(project, "test", Expected::Success);
    }
}

/// Returns the code blocks of a page, except for shell commands and the code of other languages.
fn blocks(page: &str) -> Vec<Block> {
    let mut blocks = Vec::new();
    let mut lines = page.lines().zip(1..);

    while let Some((line, number)) = lines.next() {
        let Some(language) = line.strip_prefix("```") else {
            continue;
        };

        let text = lines
            .by_ref()
            .map(|(line, _)| line)
            .take_while(|line| *line != "```")
            .map(|line| format!("{line}\n"))
            .collect();

        if !matches!(language, "sh" | "bash" | "rust") {
            blocks.push(Block { language: language.to_owned(), text, line: number });
        }
    }

    blocks
}

#[cfg(test)]
mod tests {
    use super::Lesson;

    const PAGE: &str = "Run it:\n\n```sh\nbray run\n```\n\n```bray\nfunc main() {}\n```\n\n```text\nHi\n```\n";

    #[test]
    fn a_lesson_takes_every_block_in_order() {
        let mut lesson = Lesson::new("page.md", PAGE);

        assert_eq!(lesson.bray().expect("the page has this block next"), "func main() {}\n");
        assert_eq!(lesson.place(), "page.md:7");
        assert_eq!(lesson.text().expect("the page has this block next"), "Hi\n");
        assert!(lesson.finish().is_ok());
    }

    #[test]
    fn a_block_that_nobody_takes_is_a_failure() {
        let mut lesson = Lesson::new("page.md", PAGE);

        assert!(lesson.text().is_err());
        assert!(lesson.finish().is_err_and(|error| error.starts_with("page.md:11:")));
    }
}
