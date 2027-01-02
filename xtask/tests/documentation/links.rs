//! Every link between pages leads to a file and a heading that exist.

use std::collections::{BTreeMap, BTreeSet};

use prose_style::markdown_prose;

use crate::link::{is_external, link_targets, resolve};
use crate::repository::{Tracked, read, tracked_files};

/// Agent skills and other pages that are read outside the repository link to its pages with full addresses.
const PUBLISHED: &str = "https://github.com/bray-language/bray/blob/develop/";

#[test]
fn links_lead_to_existing_pages_and_headings() {
    let tracked = Tracked::load();

    let pages = tracked_files("*.md")
        .into_iter()
        .map(|page| {
            let text = read(&page);

            (page, text)
        })
        .collect::<BTreeMap<_, _>>();

    let headings = pages
        .iter()
        .map(|(page, text)| (page.as_str(), heading_anchors(text)))
        .collect::<BTreeMap<_, _>>();

    let mut failures = Vec::new();

    for (page, text) in &pages {
        for (line, text) in markdown_prose(text).lines.iter().enumerate() {
            for target in link_targets(text) {
                let Some(path) = linked_path(page, target) else {
                    continue;
                };

                let anchor = target.split_once('#').map(|(_, anchor)| anchor);

                let problem = if !tracked.contains(&path) {
                    "that file doesn't exist"
                } else if let (Some(anchor), Some(headings)) = (anchor, headings.get(path.as_str()))
                    && !headings.contains(anchor)
                {
                    "that page has no such heading"
                } else {
                    continue;
                };

                failures.push(format!("{page}:{}: `{target}`: {problem}", line + 1));
            }
        }
    }

    assert!(failures.is_empty(), "links:\n{}", failures.join("\n"));
}

/// Returns the repository path that a link leads to, or nothing for a link to another site.
fn linked_path(page: &str, target: &str) -> Option<String> {
    match target.strip_prefix(PUBLISHED) {
        Some(published) => resolve("", published),
        None if is_external(target) => None,
        None => Some(resolve(page, target).unwrap_or_else(|| page.to_owned())),
    }
}

/// Returns the anchors that GitHub gives the headings of a page. A repeated heading gets a number.
fn heading_anchors(text: &str) -> BTreeSet<String> {
    let mut repetitions = BTreeMap::new();

    markdown_prose(text)
        .lines
        .iter()
        .zip(text.lines())
        .filter(|(prose, _)| prose.starts_with('#'))
        .map(|(_, line)| {
            let anchor = heading_text(line.trim_start_matches('#').trim())
                .to_lowercase()
                .chars()
                .filter(|character| character.is_alphanumeric() || matches!(character, ' ' | '-' | '_'))
                .map(|character| {
                    if character == ' ' {
                        '-'
                    } else {
                        character
                    }
                })
                .collect::<String>();

            let repetition = repetitions.entry(anchor.clone()).or_insert(0);

            *repetition += 1;

            match *repetition {
                1 => anchor,
                count => format!("{anchor}-{}", count - 1),
            }
        })
        .collect()
}

/// Returns a heading without the targets of its links.
fn heading_text(heading: &str) -> String {
    let mut parts = heading.split("](");
    let mut text = parts.next().unwrap_or_default().to_owned();

    for part in parts {
        text.push_str(part.split_once(')').map_or("", |(_, after)| after));
    }

    text
}

#[cfg(test)]
mod rules {
    use std::collections::BTreeSet;

    use super::{heading_anchors, linked_path};

    #[test]
    fn headings_have_the_anchors_of_github() {
        let page =
            "# Use `a.b` and [types](types.md)\n\n```text\n# Not a heading\n```\n\n## It's here\n\n## It's here\n";

        assert_eq!(
            heading_anchors(page),
            BTreeSet::from(["use-ab-and-types", "its-here", "its-here-1"].map(str::to_owned))
        );
    }

    #[test]
    fn links_to_the_published_repository_name_its_files() {
        let path = |target| linked_path("docs/language/index.md", target);

        assert_eq!(path("types.md#forms").as_deref(), Some("docs/language/types.md"));
        assert_eq!(path("#forms").as_deref(), Some("docs/language/index.md"));
        assert_eq!(path("https://example.com/types.md"), None);

        assert_eq!(
            path("https://github.com/bray-language/bray/blob/develop/docs/axioms/README.md").as_deref(),
            Some("docs/axioms/README.md")
        );
    }
}
