use bray_diagnostics::DiagnosticKind;

use crate::support::fixtures::source_errors;

const JOBS: &str = "module app;

trait Job
{
    const func pages() -> usize;
    func seen() -> usize requires(self.pages() > 0);
}

struct Print
{
    mut pages: usize;
    func seen() -> usize requires(self.pages > 0) { return self.pages; }
    mut func clear() { self.pages = 0; }
}

struct Queue { mut first: box Print; }

func count(pos print: box Print) -> usize requires(print.pages > 0) { return print.pages; }
";

fn kinds(source: &str) -> Vec<DiagnosticKind> {
    source_errors(&format!("{JOBS}{source}"))
        .into_iter()
        .map(|(kind, _)| kind)
        .collect()
}

#[track_caller]
fn assert_kinds(sources: &[&str], expected: &[DiagnosticKind]) {
    let others = sources
        .iter()
        .map(|source| (*source, kinds(source)))
        .filter(|(_, kinds)| kinds != expected)
        .collect::<Vec<_>>();

    assert!(others.is_empty(), "{others:#?}");
}

#[test]
fn a_condition_about_the_value_in_a_box_holds_for_a_call_on_the_box() {
    assert_kinds(
        &[
            "func run(pos job: box view Job) -> usize requires(job.pages() > 0) { return job.seen(); }",
            "func run(pos job: box view Job) -> usize requires(job.*.pages() > 0) { return job.seen(); }",
            "func run(pos job: &box view Job) -> usize requires(job.pages() > 0) { return job.seen(); }",
            "func run(pos job: &box view Job) -> usize requires(job.*.*.pages() > 0) { return job.seen(); }",
            "func run(pos job: box Print) -> usize requires(job.pages > 0) { return job.seen(); }",
            "func run(pos job: box Print) -> usize requires(job.*.pages > 0) { return job.seen(); }",
            "func run(pos job: &box Print) -> usize requires(job.pages > 0) { return job.seen(); }",
            "func run(pos job: &mut box Print) -> usize requires(job.pages > 0) { return job.seen(); }",
            "func run(pos queue: &Queue) -> usize requires(queue.first.pages > 0) { return queue.first.seen(); }",
            "func run(pos job: box box Print) -> usize requires(job.pages > 0) { return job.seen(); }",
            "func run(pos job: box (usize, usize)) -> usize requires(job.0 > 0) { return 10 / job.0; }",
            "func run(pos job: box Print) -> usize requires(job.pages > 0) { return count(job); }",
            "func run(pos job: box Print) -> usize { if job.pages > 0 { return count(job); } return 0; }",
            "func run() -> usize { return count(box(Print { pages = 2 })); }",
            "func first(pos job: box Print) -> usize requires(job matches box({ pages = 1 })) { return job.pages; }
            func run(pos job: box Print) -> usize requires(job.pages == 1) { return first(job); }",
        ],
        &[],
    );
}

#[test]
fn a_change_in_a_box_ends_what_a_condition_said_about_its_value() {
    assert_kinds(
        &[
            "func run(mut pos job: box Print) -> usize requires(job.pages > 0) { job.pages = 0; return job.seen(); }",
            "func run(mut pos job: box Print) -> usize requires(job.pages > 0) { job.clear(); return job.seen(); }",
            "func run(pos queue: &mut Queue) -> usize requires(queue.first.pages > 0)
            {
                queue.first = box(Print { pages = 0 });
                return queue.first.seen();
            }",
            "func run(pos job: box Print, pos other: box Print) -> usize requires(job.pages > 0)
            {
                return other.seen();
            }",
            "func run() -> usize { return count(box(Print { pages = 0 })); }",
        ],
        &[DiagnosticKind::CheckingRequirementNotProven],
    );
}

#[test]
fn a_const_function_reads_the_value_in_a_box() {
    assert_kinds(
        &[
            "const func pages(pos job: &box Print) -> usize { return job.pages; }
            func run(pos job: box Print) -> usize requires(pages(&job) > 0) { return pages(&job); }",
            "const func is_single(pos job: &box Print) -> bool { return job.* matches box({ pages = 1 }); }",
            "const func pages(pos job: &box view Job) -> usize { return job.pages(); }",
        ],
        &[],
    );
}

#[test]
fn a_const_function_does_not_change_the_value_in_a_box() {
    let found = kinds("const func clear(pos job: &mut box Print) { job.pages = 0; }");

    assert!(found.contains(&DiagnosticKind::CheckingInvalidConstantExpression), "{found:?}");
}
