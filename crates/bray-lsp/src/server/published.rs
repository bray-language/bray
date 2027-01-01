//! The diagnostics that the client shows.

use std::collections::BTreeMap;

use bray_symbols::ProductIdentity;
use serde_json::{Value, json};

use crate::model::Diagnostic;
use crate::query::FileDiagnostics;

/// What the last checks found in each file, and what the client was told about it.
///
/// The protocol lets the server replace all diagnostics of a file but not change single ones.
#[derive(Default)]
pub(super) struct PublishedDiagnostics {
    /// By URI. Several products can contain the same file.
    files: BTreeMap<String, File>,
}

#[derive(Default)]
struct File {
    found: BTreeMap<ProductIdentity, FileDiagnostics>,
    /// The version and the diagnostics that the client has, if it was told any.
    sent: Option<(Option<u64>, Vec<Diagnostic>)>,
}

impl PublishedDiagnostics {
    /// Records what a document has wrong by itself. Returns the notification that the client needs.
    ///
    /// What the last check of the product found beyond that stays until the next one ends, so it does not disappear and
    /// come back with each edit.
    pub(super) fn replace_document(&mut self, product: &ProductIdentity, mut found: FileDiagnostics) -> Option<Value> {
        // The map and the notification both name the file.
        let uri = found.uri.clone();
        let file = self.files.entry(uri.clone()).or_default();

        if let Some(previous) = file.found.remove(product) {
            let own = previous.items.len() - previous.found_by_product;

            found.found_by_product = previous.found_by_product;
            found.items.extend(previous.items.into_iter().skip(own));
        }

        file.found.insert(product.clone(), found);

        file.update(&uri)
    }

    /// Records everything that is wrong in the files of a product. Returns the notifications that the client needs.
    pub(super) fn replace_product(&mut self, product: &ProductIdentity, found: Vec<FileDiagnostics>) -> Vec<Value> {
        for file in self.files.values_mut() {
            file.found.remove(product);
        }

        for found in found {
            // The map owns its key.
            let file = self.files.entry(found.uri.clone()).or_default();

            file.found.insert(product.clone(), found);
        }

        self.update()
    }

    /// Forgets the products that `exists` rejects. Returns the notifications that the client needs.
    pub(super) fn retain_products(&mut self, exists: impl Fn(&ProductIdentity) -> bool) -> Vec<Value> {
        for file in self.files.values_mut() {
            file.found.retain(|product, _| exists(product));
        }

        self.update()
    }

    fn update(&mut self) -> Vec<Value> {
        let changes = self.files.iter_mut().filter_map(|(uri, file)| file.update(uri)).collect();

        self.files.retain(|_, file| !file.found.is_empty());

        changes
    }
}

impl File {
    /// Returns a notification if the client does not show the current diagnostics.
    fn update(&mut self, uri: &str) -> Option<Value> {
        let version = self.found.values().find_map(|found| found.version);
        let mut items = Vec::<Diagnostic>::new();

        for found in self.found.values() {
            let known = items.len();

            for item in &found.items {
                // Two products that contain the file find the same errors in it.
                if !items[..known].iter().any(|known| shows_the_same(known, item)) {
                    // The client gets one list for all products.
                    items.push(item.clone());
                }
            }
        }

        let current = (version, items);

        if self.sent.as_ref() == Some(&current) {
            return None;
        }

        let mut params = json!({ "uri": uri, "diagnostics": current.1 });

        self.sent = Some(current);

        if let Some(version) = version {
            params["version"] = json!(version);
        }

        Some(params)
    }
}

fn shows_the_same(left: &Diagnostic, right: &Diagnostic) -> bool {
    (left.range, left.code, &left.message) == (right.range, right.code, &right.message)
}

#[cfg(test)]
mod tests {
    use bray_symbols::{PackageIdentity, ProductIdentity};
    use serde_json::Value;

    use super::PublishedDiagnostics;
    use crate::model::{Diagnostic, DiagnosticData, Position, Range};
    use crate::query::FileDiagnostics;

    #[test]
    fn what_only_the_product_check_finds_stays_while_the_document_changes() {
        let mut published = PublishedDiagnostics::default();
        let app = product("app");

        let first = published.replace_product(&app, vec![file("a", Some(1), &["own", "product"], 1)]);
        let edited = published.replace_document(&app, file("a", Some(2), &["new"], 0));
        let checked = published.replace_product(&app, vec![file("a", Some(2), &["new"], 0)]);

        assert_eq!(shown(&first), [("a", vec!["own", "product"])]);
        assert_eq!(shown(edited.as_slice()), [("a", vec!["new", "product"])]);
        assert_eq!(shown(&checked), [("a", vec!["new"])]);
    }

    #[test]
    fn only_files_with_changed_diagnostics_are_sent() {
        let mut published = PublishedDiagnostics::default();
        let app = product("app");

        published.replace_product(&app, vec![file("a", None, &["same"], 0), file("b", None, &["old"], 0)]);

        let changed = published.replace_product(&app, vec![file("a", None, &["same"], 0)]);

        assert_eq!(shown(&changed), [("b", vec![])]);

        assert_eq!(
            published.replace_product(&app, vec![file("a", None, &["same"], 0)]),
            [] as [Value; 0]
        );
    }

    #[test]
    fn a_file_of_two_products_shows_each_error_once() {
        let mut published = PublishedDiagnostics::default();
        let app = product("app");
        let tests = product("tests");

        published.replace_product(&app, vec![file("a", None, &["both"], 0)]);

        let both = published.replace_product(&tests, vec![file("a", None, &["both", "tests"], 0)]);
        let removed = published.retain_products(|product| *product == app);

        assert_eq!(shown(&both), [("a", vec!["both", "tests"])]);
        assert_eq!(shown(&removed), [("a", vec!["both"])]);
    }

    fn shown(messages: &[Value]) -> Vec<(&str, Vec<&str>)> {
        messages
            .iter()
            .map(|message| {
                let items = message["diagnostics"].as_array().expect("a notification lists its diagnostics");

                (
                    message["uri"].as_str().expect("a notification names its file"),
                    items.iter().filter_map(|item| item["message"].as_str()).collect(),
                )
            })
            .collect()
    }

    fn file(uri: &str, version: Option<u64>, messages: &[&str], found_by_product: usize) -> FileDiagnostics {
        let position = Position { line: 0, character: 0 };

        let items = messages
            .iter()
            .map(|message| Diagnostic {
                range: Range { start: position, end: position },
                severity: 1,
                code: 1,
                source: "bray",
                message: (*message).to_owned(),
                data: DiagnosticData { source_version: 1, diagnostic_ordinal: 0 },
                related_information: Vec::new(),
            })
            .collect();

        FileDiagnostics {
            uri: uri.to_owned(),
            version,
            items,
            found_by_product,
        }
    }

    fn product(name: &str) -> ProductIdentity {
        let package = PackageIdentity::try_new("test.package").expect("the package identity is valid");

        ProductIdentity::try_new(package, name).expect("the product identity is valid")
    }
}
