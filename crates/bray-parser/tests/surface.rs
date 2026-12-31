use std::collections::{BTreeMap, BTreeSet};

use bray_parser::parse_source_unit;
use bray_source::{SourceId, SourceIdentity, SourceOrigin, SourceSnapshot, SourceVersion, StableRange};
use bray_syntax::{
    SourceSyntaxNode, SourceUnitSyntax, SyntaxKind, SyntaxNodeView, SyntaxWalkControl, SyntaxWalkEvent,
    walk_source_unit,
};

/// A source with a body in every place that can hold one.
const SOURCE: &str = "module app;

const limit: i32 = 1 + 2;
static mut counter: i32 = 0;
predicate small(value: i32) = value < 10;

// before the function
func scale(factor: i32, by: i32 = 2) -> i32
    requires(factor > 0)
{
    let twice = lambda(value: i32) -> i32 { return value * by; };

    // note
    return twice(factor);
}

struct Point
{
    x: i32 = 1;

    func length(self) -> i32
    {
        return self.x;
    }
}

func last() {} // end
";

#[test]
fn nodes_outside_bodies_keep_their_anchors() {
    let source = parse(SOURCE);
    let surface = nodes(&source.surface());

    assert!(surface.is_subset(&nodes(&source)));
}

#[test]
fn broken_bodies_keep_the_anchors_around_them() {
    let source = parse(&SOURCE.replace("return twice(factor);", "return twice(factor"));
    let surface = nodes(&source.surface());

    assert!(surface.is_subset(&nodes(&source)));
}

#[test]
fn surfaces_hold_nothing_of_a_body() {
    let surface = parse(SOURCE).surface();

    assert!(nodes(&surface).iter().all(|(kind, ..)| *kind != SyntaxKind::ReturnExpression));
}

#[test]
fn body_edits_keep_the_content_of_the_surface() {
    assert_same_surface("return self.x;", "let x = self.x;\n        return x + 1;", true);
}

#[test]
fn initializer_edits_keep_the_content_of_the_surface() {
    assert_same_surface("1 + 2", "40", true);
}

#[test]
fn comments_keep_the_content_of_the_surface() {
    assert_same_surface("// before the function", "/* a longer comment */\n", true);
}

#[test]
fn comments_in_a_signature_change_the_content_of_the_surface() {
    assert_same_surface("requires(factor > 0)", "requires(factor /* scale */ > 0)", false);
}

#[test]
fn an_edit_changes_only_its_own_body() {
    let edited = SOURCE.replace("return self.x;", "return self.x + 1;");

    assert_eq!(changed_bodies(&edited), [4]);
}

#[test]
fn an_edit_of_an_initializer_changes_only_its_own_body() {
    for (body, (before, after)) in [
        ("1 + 2", "40"),
        ("i32 = 0", "i32 = 5"),
        ("value < 10", "value < 20"),
    ]
    .into_iter()
    .enumerate()
    {
        assert_eq!(changed_bodies(&SOURCE.replace(before, after)), [body]);
    }
}

#[test]
fn a_comment_in_a_body_changes_the_body() {
    let edited = SOURCE.replace("// note", "// another note");

    assert_eq!(changed_bodies(&edited), [3]);
}

#[test]
fn a_comment_between_declarations_changes_no_body() {
    let edited = SOURCE.replace("// before the function", "// a longer comment\n");

    assert_eq!(changed_bodies(&edited), [0; 0]);
}

#[test]
fn renames_change_the_content_of_the_surface() {
    assert_same_surface("func last", "func final", false);
}

#[test]
fn contract_edits_change_the_content_of_the_surface() {
    assert_same_surface("factor > 0", "factor > 1", false);
}

#[test]
fn a_constant_in_a_signature_belongs_to_the_surface() {
    let [before, after] = [3, 4].map(|step| {
        format!("module app; struct Items {{ all: [u8; {{ const STEP: usize = {step}; yield STEP; }}]; }}")
    });

    let before = parse(&before);

    assert!(!continue_source(&before, &after).changed_regions(&before).keeps_surface());
}

#[test]
fn a_body_that_breaks_keeps_the_content_of_the_surface() {
    assert_same_surface("return self.x;", "return self.;", true);
}

#[test]
fn a_new_declaration_moves_no_other() {
    for place in [
        "const limit",
        "// before the function",
        "struct Point",
        "func last",
        "// end",
    ] {
        for new in [
            "struct New { value: i32; }\n",
            "func new() { return; }\n",
            "const NEW: i32 = 3;\n",
        ] {
            assert_nodes_stay(SOURCE, &SOURCE.replace(place, &format!("{new}{place}")), &[]);
        }
    }

    // A new member changes the struct, but not the members beside it.
    for place in ["x: i32 = 1;", "func length"] {
        let edited = SOURCE.replace(place, &format!("func new(self) {{ return; }}\n    {place}"));

        assert_nodes_stay(SOURCE, &edited, &[]);
    }
}

#[test]
fn a_removed_declaration_moves_no_other() {
    assert_nodes_stay(
        SOURCE,
        &SOURCE.replace("predicate small(value: i32) = value < 10;", ""),
        &["predicate small"],
    );

    assert_nodes_stay(SOURCE, &SOURCE.replace("static mut counter: i32 = 0;", ""), &["static mut"]);
}

#[test]
fn a_new_or_removed_declaration_changes_what_is_around_it() {
    let source = parse(SOURCE);
    let edited = continue_source(&source, &SOURCE.replace("func length(self)", "func area(self) {}\n    func length(self)"));

    let (_, start, end, _) = nodes(&source)
        .into_iter()
        .find(|(kind, ..)| *kind == SyntaxKind::StructDeclaration)
        .map(|(kind, full, _, recovered)| (kind, full.start().region(), full.end().region(), recovered))
        .expect("the source has a struct");

    assert!(!edited.changed_regions(&source).keeps_surface_between(start, end));
    assert!(!source.changed_regions(&edited).keeps_surface_between(start, end));
}

#[test]
fn a_changed_signature_moves_no_other_declaration() {
    let edited = SOURCE.replace("scale(factor: i32, by: i32 = 2)", "scale(factor: i32)");

    assert_nodes_stay(SOURCE, &edited, &["func scale"]);
    assert_nodes_stay(SOURCE, &SOURCE.replace("limit: i32", "limit: &i32"), &["const limit"]);
}

#[test]
fn a_moved_declaration_moves_no_other() {
    let last = "func last() {}";

    let edited = SOURCE.replace(last, "").replace("const limit", &format!("{last}\nconst limit"));

    assert_nodes_stay(SOURCE, &edited, &[last]);
}

#[test]
fn an_implementation_without_a_name_moves_no_other() {
    let source = "module app;
        impl Point(Shown) { func show() { return; } }
        impl Point(Counted) { func count() { return; } }";

    let edited = source.replace(
        "impl Point(Shown)",
        "impl Point(Named) { func name() { return; } }\nimpl Point(Shown)",
    );

    assert_nodes_stay(source, &edited, &[]);
}

/// Checks that every node of a declaration keeps its position, unless the declaration starts with one of `changed`.
#[track_caller]
fn assert_nodes_stay(before: &str, after: &str, changed: &[&str]) {
    assert_ne!(before, after);

    let source = parse(before);
    let edited = continue_source(&source, after);
    let after_edit = nodes_of_declarations(&edited);
    let regions = edited.changed_regions(&source);

    for (declaration, nodes) in nodes_of_declarations(&source) {
        if !changed.iter().any(|changed| declaration.starts_with(changed)) {
            assert_eq!(Some(&nodes), after_edit.get(&declaration), "{declaration} in\n{after}");

            for region in nodes.iter().map(|(_, full, _)| full.start().region()) {
                assert!(
                    regions.keeps_surface_between(region, region) && regions.keeps_body(region),
                    "{declaration} in\n{after}"
                );
            }
        }
    }
}

/// Returns the nodes of each declaration without those of the declarations in it, by the first line of the declaration.
fn nodes_of_declarations(source: &SourceUnitSyntax) -> BTreeMap<String, Vec<(SyntaxKind, StableRange, StableRange)>> {
    let mut declarations = BTreeMap::<String, Vec<_>>::new();
    let mut open = vec!["the source".to_owned()];

    let is_declaration = |node: &SyntaxNodeView<'_>| format!("{:?}", node.kind()).ends_with("Declaration");

    walk_source_unit(source, |event| {
        match event {
            SyntaxWalkEvent::EnterNode(node) => {
                if is_declaration(&node) {
                    let text = node.range().slice_str(source.source().text()).expect("a node has text");

                    open.push(text.lines().next().unwrap_or_default().to_owned());
                }

                let declaration = open.last().expect("the source is always open");

                let (full, text) = source.source().layout().stable_node_ranges(node.full_range(), node.range());

                declarations
                    .entry(declaration.clone())
                    .or_default()
                    .push((node.kind(), full, text));
            }
            SyntaxWalkEvent::ExitNode(node) if is_declaration(&node) => {
                open.pop();
            }
            _ => {}
        }

        SyntaxWalkControl::Continue
    });

    declarations
}

fn assert_same_surface(before: &str, after: &str, expected: bool) {
    let edited = SOURCE.replace(before, after);

    assert_ne!(edited, SOURCE, "the source contains {before}");

    let source = parse(SOURCE);

    assert_eq!(continue_source(&source, &edited).changed_regions(&source).keeps_surface(), expected);
}

/// Returns the places of the changed bodies among all bodies of [`SOURCE`].
fn changed_bodies(edited: &str) -> Vec<usize> {
    let source = parse(SOURCE);
    let edited = continue_source(&source, edited);
    let changed = edited.changed_regions(&source);
    let bodies = source.source().layout().regions().bodies().enumerate();

    bodies
        .filter(|(_, region)| !changed.keeps_body(*region))
        .map(|(place, _)| place)
        .collect()
}

fn nodes(source: &SourceUnitSyntax) -> BTreeSet<(SyntaxKind, StableRange, StableRange, bool)> {
    let mut nodes = BTreeSet::new();

    walk_source_unit(source, |event| {
        if let SyntaxWalkEvent::EnterNode(node) = event {
            let (full, text) = source.source().layout().stable_node_ranges(node.full_range(), node.range());

            nodes.insert((node.kind(), full, text, node.is_recovered()));
        }

        SyntaxWalkControl::Continue
    });

    nodes
}

fn parse(text: &str) -> SourceUnitSyntax {
    parse_source_unit(&snapshot(text)).source_unit().clone()
}

/// Parses `text` as the next version of `source`.
fn continue_source(source: &SourceUnitSyntax, text: &str) -> SourceUnitSyntax {
    let snapshot = snapshot(text);

    snapshot.continue_regions(source.source());

    parse_source_unit(&snapshot).source_unit().clone()
}

fn snapshot(text: &str) -> SourceSnapshot {
    SourceSnapshot::new(
        SourceId::new(0),
        SourceIdentity::new(0),
        SourceOrigin::virtual_source("surface-test"),
        SourceVersion::new(0),
        text,
    )
    .expect("a test source is short")
}
