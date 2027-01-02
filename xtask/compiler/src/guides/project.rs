use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use super::source::Source;

const MAIN: &str = "src/main.bray";

/// The files that `bray init` creates.
pub(super) const NEW_PROJECT: [&str; 3] = ["bray-package.json", "bray-workspace.json", MAIN];

/// The files of a project at one point of a guide, and the arguments that its program gets.
#[derive(Clone)]
pub(super) struct Project {
    name: String,
    files: BTreeMap<String, Source>,
    pub(super) arguments: Vec<&'static str>,
}

impl Project {
    /// Reads a project that `bray init` has created.
    pub(super) fn read(directory: &Path, name: &str) -> Result<Self, String> {
        let root = directory.join(name);

        let mut project = Self {
            name: name.to_owned(),
            files: BTreeMap::new(),
            arguments: Vec::new(),
        };

        for file in NEW_PROJECT {
            let path = root.join(file);
            let text = fs::read_to_string(&path).map_err(|error| xtask::workspace::io_error("read", &path, error))?;

            project.add(file, text);
        }

        Ok(project)
    }

    /// Creates the project below `directory` and returns its root.
    pub(super) fn write(&self, directory: &Path) -> Result<PathBuf, String> {
        let root = directory.join(&self.name);

        for (path, source) in &self.files {
            let path = root.join(path);
            let parent = path.parent().expect("a file of the project is below its root");

            fs::create_dir_all(parent).map_err(|error| xtask::workspace::io_error("create", parent, error))?;
            fs::write(&path, source.text()).map_err(|error| xtask::workspace::io_error("write", &path, error))?;
        }

        Ok(root)
    }

    pub(super) fn add(&mut self, path: &str, text: impl Into<String>) {
        self.files.entry(path.to_owned()).or_default().set(text);
    }

    pub(super) fn rename(&mut self, from: &str, to: &str) -> Result<(), String> {
        let source = self
            .files
            .remove(from)
            .ok_or_else(|| format!("the project has no file {from}"))?;

        self.files.insert(to.to_owned(), source);

        Ok(())
    }

    pub(super) fn file(&mut self, path: &str) -> Result<&mut Source, String> {
        self.files
            .get_mut(path)
            .ok_or_else(|| format!("the project has no file {path}"))
    }

    pub(super) fn main(&mut self) -> Result<&mut Source, String> {
        self.file(MAIN)
    }

    /// Returns the paths of the Bray files with their contents.
    pub(super) fn sources(&self) -> impl Iterator<Item = (&str, &str)> {
        self.files
            .iter()
            .filter(|(path, _)| path.ends_with(".bray"))
            .map(|(path, source)| (path.as_str(), source.text()))
    }
}
