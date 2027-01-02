use super::super::command::Guide;
use super::{data, first_steps, going_further, ownership, real_program};

/// Follows every page. Later pages continue with the projects of earlier ones.
pub(in crate::guides) fn follow(guide: &mut Guide<'_>) -> Result<(), String> {
    let new = guide.new_project("deliveries")?;
    let stable = guide.new_project("stable")?;

    guide.follow("learn-bray/01-run-your-first-program.md", |lesson| {
        first_steps::run_your_first_program(lesson, new.clone())
    })?;

    guide.follow("learn-bray/02-values-numbers-and-text.md", |lesson| {
        first_steps::values_numbers_and_text(lesson, new.clone())
    })?;

    guide.follow("learn-bray/03-functions-and-contracts.md", |lesson| {
        first_steps::functions_and_contracts(lesson, new.clone())
    })?;

    guide.follow("learn-bray/04-decisions-and-loops.md", |lesson| {
        first_steps::decisions_and_loops(lesson, new.clone())
    })?;

    let deliveries = guide.follow("learn-bray/05-structs-and-methods.md", |lesson| {
        data::structs_and_methods(lesson, new)
    })?;

    let deliveries = guide.follow("learn-bray/06-unions-and-patterns.md", |lesson| {
        data::unions_and_patterns(lesson, deliveries)
    })?;

    let deliveries = guide.follow("learn-bray/07-missing-values-and-errors.md", |lesson| {
        data::missing_values_and_errors(lesson, deliveries)
    })?;

    guide.follow("learn-bray/08-ownership.md", |lesson| ownership::owners(lesson, stable.clone()))?;
    guide.follow("learn-bray/09-borrowing.md", |lesson| ownership::borrowing(lesson, stable))?;

    let deliveries = guide.follow("learn-bray/10-lists-and-maps.md", |lesson| {
        ownership::lists_and_maps(lesson, deliveries)
    })?;

    let deliveries = guide.follow("learn-bray/11-files-modules-and-packages.md", |lesson| {
        real_program::files_modules_and_packages(lesson, deliveries)
    })?;

    let deliveries = guide.follow("learn-bray/12-tests.md", |lesson| real_program::tests(lesson, deliveries))?;

    let deliveries = guide.follow("learn-bray/13-traits-and-generics.md", |lesson| {
        going_further::traits_and_generics(lesson, deliveries)
    })?;

    let errands = guide.new_project("errands")?;

    let deliveries = guide.follow("learn-bray/14-cleanup-and-tasks.md", |lesson| {
        going_further::cleanup_and_tasks(lesson, deliveries, errands)
    })?;

    guide.follow("learn-bray/15-contracts-and-trust.md", |lesson| {
        going_further::contracts_and_trust(lesson, deliveries)
    })?;

    Ok(())
}
