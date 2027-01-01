//! Compares revised snapshots with fresh ones over sequences of edits.

use bray_compilation::Compilation;
use bray_testing::EditedProject;

use crate::test_support::package_identity;

fn assert_updates_match_fresh_snapshots(seed: u64, count: usize) {
    let mut project = EditedProject::new(seed);
    let mut snapshot = Compilation::load_sources(package_identity(), project.sources());
    let mut edits = Vec::new();

    assert!(!snapshot.check_diagnostics().has_errors(), "{:?}", snapshot.check_diagnostics());

    for _ in 0..count {
        edits.push(project.edit());

        snapshot = snapshot.updated_sources(project.sources());

        let fresh = Compilation::load_sources(package_identity(), project.sources());

        assert_same_diagnostics(&snapshot, &fresh, &project, &edits);
    }
}

fn assert_same_diagnostics(updated: &Compilation, fresh: &Compilation, project: &EditedProject, edits: &[String]) {
    let [updated, fresh] = [updated, fresh].map(diagnostics_with_text_places);

    if updated == fresh {
        return;
    }

    let only = |left: &[String], right: &[String]| {
        left.iter()
            .filter(|diagnostic| !right.contains(diagnostic))
            .map(|diagnostic| format!("\n  {diagnostic}"))
            .collect::<String>()
    };

    let sources = project
        .sources()
        .iter()
        .map(|source| format!("\n{}", source.text().unwrap_or_default()))
        .collect::<String>();

    panic!(
        "an update reports other diagnostics than a fresh load after {edits:#?}\nonly updated:{}\nonly fresh:{}\n{sources}",
        only(&updated, &fresh),
        only(&fresh, &updated),
    );
}

/// Describes each diagnostic with its places in the text and in the list of declarations. The stable positions and the
/// declarations of an updated snapshot have other numbers than those of a fresh load.
fn diagnostics_with_text_places(compilation: &Compilation) -> Vec<String> {
    let product = compilation.product_source_graph().expect("the source graph must build");

    compilation
        .check_diagnostics()
        .iter()
        .map(|diagnostic| {
            let labels = diagnostic
                .labels()
                .iter()
                .map(|label| (label.kind(), label.style(), label.args(), compilation.text_span(label.span())))
                .collect::<Vec<_>>();

            let related = diagnostic
                .related_locations()
                .iter()
                .map(|location| (location.kind(), location.args(), compilation.text_span(location.span())))
                .collect::<Vec<_>>();

            let suggestions = diagnostic
                .suggestions()
                .iter()
                .map(|suggestion| {
                    let edits = suggestion
                        .edits()
                        .iter()
                        .map(|edit| (edit.replacement(), compilation.text_span(edit.span())))
                        .collect::<Vec<_>>();

                    (suggestion.kind(), suggestion.args(), edits)
                })
                .collect::<Vec<_>>();

            let text = format!(
                "{:?} {:?} {:?} {:?} {:?} {labels:?} {related:?} {suggestions:?}",
                diagnostic.severity(),
                diagnostic.kind(),
                diagnostic.args(),
                diagnostic.primary_span().map(|span| compilation.text_span(span)),
                diagnostic.notes(),
            );

            (0..)
                .zip(product.declarations().declarations())
                .fold(text, |text, (place, declaration)| {
                    text.replace(
                        &format!("declaration: {} }}", declaration.id().raw()),
                        &format!("declaration: #{place} }}"),
                    )
                })
        })
        .collect()
}

#[test]
fn updates_report_the_diagnostics_of_a_fresh_load() {
    for seed in 1..=4 {
        assert_updates_match_fresh_snapshots(seed, 40);
    }
}

#[test]
fn an_update_during_a_check_keeps_only_results_that_it_can_read() {
    for seed in 1..=8 {
        let mut project = EditedProject::new(seed);
        let previous = Compilation::load_sources(package_identity(), project.sources());

        // The check publishes results while the updates decide what they keep.
        std::thread::scope(|scope| {
            let check = scope.spawn(|| previous.check_diagnostics().len());
            let mut updates = Vec::new();

            while !check.is_finished() {
                project.edit();

                updates.push((
                    previous.updated_sources(project.sources()),
                    Compilation::load_sources(package_identity(), project.sources()),
                ));
            }

            for (updated, fresh) in updates {
                assert_eq!(diagnostics_with_text_places(&updated), diagnostics_with_text_places(&fresh));
            }
        });
    }
}
