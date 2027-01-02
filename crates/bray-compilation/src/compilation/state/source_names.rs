use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use bray_base::NonEmptySharedStr;
use bray_source::{SourceId, SourceSnapshot, SourceStore};

/// The names that programs and compiled packages give the source files of one package.
///
/// A name doesn't depend on where the package is built, so a program tells nothing about the computer that built it.
pub(in crate::compilation) struct SourceNames(BTreeMap<SourceId, NonEmptySharedStr>);

impl SourceNames {
    /// Names each file by its path beneath `root`. A file outside it has its relative path, or its path beneath the
    /// directory that holds all source files.
    pub(super) fn new(sources: &SourceStore, root: Option<&Path>) -> Self {
        let shared = common_directory(sources.iter().filter_map(|source| source.origin().file_path()));

        Self(
            sources
                .iter()
                .map(|source| (source.source_id(), source_name(source, root, &shared)))
                .collect(),
        )
    }

    /// Returns the name of a source file of the package or of a declaration that the compiler provides.
    pub(super) fn get(&self, source: &SourceSnapshot) -> NonEmptySharedStr {
        // The clone shares the stored name.
        self.0
            .get(&source.source_id())
            .cloned()
            .unwrap_or_else(|| source_name(source, None, Path::new("")))
    }
}

fn source_name(source: &SourceSnapshot, root: Option<&Path>, shared: &Path) -> NonEmptySharedStr {
    let origin = source.origin();

    let name = match origin.file_path() {
        Some(path) => file_name(path, root, shared),
        None => origin
            .virtual_name()
            .or_else(|| origin.generated_name())
            .or_else(|| origin.test_fixture_name())
            .or_else(|| origin.lsp_uri())
            .unwrap_or_default()
            .to_owned(),
    };

    NonEmptySharedStr::try_new(name).unwrap_or_else(|| {
        NonEmptySharedStr::try_new(format!("source-{}.bray", source.identity().raw()))
            .expect("a numbered name has text")
    })
}

fn file_name(path: &Path, root: Option<&Path>, shared: &Path) -> String {
    let name = match root.and_then(|root| path.strip_prefix(root).ok()) {
        Some(name) => name,
        None if path.is_relative() => path.strip_prefix(".").unwrap_or(path),
        None => path.strip_prefix(shared).unwrap_or(path),
    };

    name.to_string_lossy().replace('\\', "/")
}

fn common_directory<'a>(paths: impl Iterator<Item = &'a Path>) -> PathBuf {
    paths
        .map(|path| path.parent().unwrap_or(Path::new("")).to_path_buf())
        .reduce(|left, right| {
            left.components()
                .zip(right.components())
                .take_while(|(left, right)| left == right)
                .map(|(component, _)| component)
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use bray_source::{SourceIdentity, SourceInput, SourceStore, SourceVersion};

    use super::SourceNames;

    /// Returns the names of files in the given order.
    fn names(root: Option<&str>, paths: &[&Path]) -> Vec<String> {
        let mut sources = SourceStore::default();

        for (identity, path) in (0..).zip(paths) {
            sources
                .insert_input(SourceInput::file_bytes(
                    SourceIdentity::new(identity),
                    path.to_path_buf(),
                    SourceVersion::new(0),
                    b"module app;".to_vec(),
                ))
                .expect("the source must load");
        }

        let names = SourceNames::new(&sources, root.map(|root| root.as_ref()));

        sources.iter().map(|source| names.get(source).as_str().to_owned()).collect()
    }

    /// Returns a path that is absolute on every host.
    fn absolute(path: &str) -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join(path)
    }

    #[test]
    fn files_beneath_the_source_root_have_their_path_from_there() {
        let root = absolute("work");
        let root = root.to_str().expect("the directory must have a text path");

        assert_eq!(
            names(
                Some(root),
                &[
                    &absolute("work/app/src/main.bray"),
                    &absolute("work/text/src/text.bray")
                ]
            ),
            ["app/src/main.bray", "text/src/text.bray"]
        );
    }

    #[test]
    fn files_outside_the_source_root_start_at_the_directory_that_all_files_share() {
        assert_eq!(names(None, &[&absolute("app/src/main.bray")]), ["main.bray"]);

        assert_eq!(
            names(None, &[&absolute("app/a/x.bray"), &absolute("app/b/y.bray")]),
            ["a/x.bray", "b/y.bray"]
        );
    }

    #[test]
    fn relative_files_keep_their_path() {
        assert_eq!(
            names(None, &["src/main.bray".as_ref(), "./src/text.bray".as_ref()]),
            ["src/main.bray", "src/text.bray"]
        );
    }
}
