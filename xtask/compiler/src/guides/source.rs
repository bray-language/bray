/// The text of a source file that a guide changes step by step.
#[derive(Clone, Default)]
pub(super) struct Source(String);

impl Source {
    pub(super) fn text(&self) -> &str {
        &self.0
    }

    pub(super) fn set(&mut self, text: impl Into<String>) {
        self.0 = text.into();
    }

    /// Replaces text that occurs exactly once.
    pub(super) fn replace(&mut self, old: &str, new: &str) -> Result<(), String> {
        match self.0.matches(old).count() {
            1 => {
                self.0 = self.0.replacen(old, new, 1);

                Ok(())
            }
            count => Err(format!("the program has {count} places with this text, and not one:\n{old}")),
        }
    }

    /// Replaces whole lines. The new lines get the indentation of the old ones.
    pub(super) fn replace_lines(&mut self, old: &str, new: &str) -> Result<(), String> {
        let (range, indentation) = self.find_lines(old)?;

        self.0.replace_range(range, &indented(new, indentation));

        Ok(())
    }

    pub(super) fn insert_before(&mut self, line: &str, snippet: &str) -> Result<(), String> {
        let (range, indentation) = self.find_lines(line)?;

        self.0.insert_str(range.start, &indented(snippet, indentation));

        Ok(())
    }

    /// Inserts lines and an empty line.
    pub(super) fn insert_paragraph_before(&mut self, line: &str, snippet: &str) -> Result<(), String> {
        let (range, indentation) = self.find_lines(line)?;

        self.0.insert_str(range.start, &format!("{}\n", indented(snippet, indentation)));

        Ok(())
    }

    pub(super) fn insert_after(&mut self, line: &str, snippet: &str) -> Result<(), String> {
        let (range, indentation) = self.find_lines(line)?;

        self.0.insert_str(range.end, &indented(snippet, indentation));

        Ok(())
    }

    /// Adds a declaration to the end of the file.
    pub(super) fn append(&mut self, declaration: &str) {
        self.0.push('\n');
        self.0.push_str(declaration);
    }

    /// Adds lines to the end of the body of a declaration.
    pub(super) fn append_to(&mut self, header: &str, snippet: &str) -> Result<(), String> {
        let found = self.find_declaration(header)?;

        let end = self.0[..found.end]
            .trim_end()
            .rfind('\n')
            .ok_or("the declaration has no body")?
            + 1;

        let empty = self.0[..end].trim_end().ends_with('{');

        let separator = if empty {
            ""
        } else {
            "\n"
        };

        self.0
            .insert_str(end, &format!("{separator}{}", indented(snippet, found.indentation + 4)));

        Ok(())
    }

    /// Adds lines and an empty line to the start of the body of a function.
    pub(super) fn prepend_to(&mut self, header: &str, snippet: &str) -> Result<(), String> {
        let found = self.find_declaration(header)?;
        let body = self.0[found.start..].find("{\n").ok_or("the declaration has no body")? + found.start + 2;

        self.0
            .insert_str(body, &format!("{}\n", indented(snippet, found.indentation + 4)));

        Ok(())
    }

    /// Adds a declaration above another one.
    pub(super) fn add_before(&mut self, header: &str, declaration: &str) -> Result<(), String> {
        let found = self.find_declaration(header)?;

        self.0
            .insert_str(found.start, &format!("{}\n", indented(declaration, found.indentation)));

        Ok(())
    }

    /// Adds a declaration below another one.
    pub(super) fn add_after(&mut self, header: &str, declaration: &str) -> Result<(), String> {
        let found = self.find_declaration(header)?;

        self.0
            .insert_str(found.end, &format!("\n{}", indented(declaration, found.indentation)));

        Ok(())
    }

    pub(super) fn replace_declaration(&mut self, header: &str, declaration: &str) -> Result<(), String> {
        let found = self.find_declaration(header)?;

        self.0
            .replace_range(found.start..found.end, &indented(declaration, found.indentation));

        Ok(())
    }

    /// Removes a declaration and the empty line that separated it, and returns its text.
    pub(super) fn take(&mut self, header: &str) -> Result<String, String> {
        let found = self.find_declaration(header)?;
        let declaration = self.0[found.start..found.end].to_owned();

        if self.0[found.end..].starts_with('\n') {
            self.0.replace_range(found.start..=found.end, "");
        } else {
            self.0.replace_range(found.start - 1..found.end, "");
        }

        Ok(declaration)
    }

    fn find_declaration(&self, header: &str) -> Result<Declaration, String> {
        let mut found = Vec::new();
        let mut attributes = None;
        let mut start = 0;

        for line in self.0.split_inclusive('\n') {
            let trimmed = line.trim_start();

            if trimmed.starts_with('@') {
                attributes.get_or_insert(start);
            } else {
                let name_ends = trimmed
                    .strip_prefix(header)
                    .is_some_and(|rest| !rest.starts_with(|next: char| next.is_alphanumeric() || next == '_'));

                if name_ends {
                    let indentation = line.len() - trimmed.len();
                    let end = start + declaration_length(&self.0[start..], indentation);

                    found.push(Declaration {
                        start: attributes.unwrap_or(start),
                        end,
                        indentation,
                    });
                }

                attributes = None;
            }

            start += line.len();
        }

        match <[Declaration; 1]>::try_from(found) {
            Ok([declaration]) => Ok(declaration),
            Err(found) => Err(format!(
                "the program has {} declarations that start with `{header}`, and not one",
                found.len()
            )),
        }
    }

    fn find_lines(&self, wanted: &str) -> Result<(std::ops::Range<usize>, usize), String> {
        let wanted = wanted.trim_end();
        let mut found = Vec::new();
        let mut start = 0;

        for line in self.0.split_inclusive('\n') {
            let indentation = line.len() - line.trim_start_matches(' ').len();
            let candidate = indented(wanted, indentation);

            if self.0[start..].starts_with(&candidate) {
                found.push((start..start + candidate.len(), indentation));
            }

            start += line.len();
        }

        match <[_; 1]>::try_from(found) {
            Ok([lines]) => Ok(lines),
            Err(found) => Err(format!(
                "the program has {} places with these lines, and not one:\n{wanted}",
                found.len()
            )),
        }
    }
}

struct Declaration {
    start: usize,
    end: usize,
    indentation: usize,
}

/// Returns the length of the declaration at the start of `text`.
///
/// Its body ends at the first line that starts with a closing brace at the indentation of the declaration. A
/// declaration without a body ends with a semicolon.
fn declaration_length(text: &str, indentation: usize) -> usize {
    let closing = format!("{}}}", " ".repeat(indentation));
    let mut length = 0;
    let mut has_body = false;

    for line in text.split_inclusive('\n') {
        length += line.len();
        has_body |= line.trim() == "{";

        if line.starts_with(&closing)
            || (!has_body && (line.trim_end().ends_with(';') || line.trim_end().ends_with("{}")))
        {
            return length;
        }
    }

    length
}

/// Returns `text` with every line that isn't empty indented, and with a line break at the end.
pub(super) fn indented(text: &str, indentation: usize) -> String {
    let margin = " ".repeat(indentation);

    text.trim_end()
        .lines()
        .map(|line| {
            if line.is_empty() {
                "\n".to_owned()
            } else {
                format!("{margin}{line}\n")
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::Source;

    const PROGRAM: &str = "module app;\n\nconst SIZE: i32 = 10;\n\n@parts(Copyable)\nstruct Cart\n{\n    size: i32;\n\n    func room() -> i32\n    {\n        return 1;\n    }\n}\n\nfunc main()\n{\n}\n";

    fn source() -> Source {
        Source(PROGRAM.to_owned())
    }

    #[test]
    fn a_snippet_takes_the_indentation_of_its_place() {
        let mut source = source();

        source
            .append_to("func main", "if true\n{\n    stop();\n}\n")
            .expect("the place exists once");

        source.append_to("func main", "go();\n").expect("the place exists once");

        source
            .replace_lines("return 1;\n", "return 2;\n")
            .expect("the place exists once");

        assert!(source.text().ends_with(
            "        return 2;\n    }\n}\n\nfunc main()\n{\n    if true\n    {\n        stop();\n    }\n\n    go();\n}\n"
        ));
    }

    #[test]
    fn a_declaration_includes_its_attributes_and_its_body() {
        let mut source = source();

        source
            .replace_declaration("func room", "func room() -> i32;\n")
            .expect("the place exists once");

        assert_eq!(
            source.take("struct Cart").expect("the place exists once"),
            "@parts(Copyable)\nstruct Cart\n{\n    size: i32;\n\n    func room() -> i32;\n}\n"
        );

        assert_eq!(source.take("func main").expect("the place exists once"), "func main()\n{\n}\n");
        assert_eq!(source.text(), "module app;\n\nconst SIZE: i32 = 10;\n");
    }

    #[test]
    fn a_place_must_be_unique() {
        let mut source = source();

        assert!(source.replace("i32", "u8").is_err());
        assert!(source.replace_lines("return 3;\n", "").is_err());
        assert!(source.take("struct Car").is_err());
    }
}
