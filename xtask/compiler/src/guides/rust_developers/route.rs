use super::super::command::Guide;
use super::super::lesson::Lesson;
use super::super::project::Project;
use super::{basics, concurrency, interfaces};

type Steps = fn(&mut Lesson, Project) -> Result<(), String>;

/// Follows every page. Each one has a project of its own.
pub(in crate::guides) fn follow(guide: &mut Guide<'_>) -> Result<(), String> {
    let pages: [(&str, &str, Steps); 8] = [
        ("01-build-and-organize.md", "pantry", basics::build_and_organize),
        ("02-data-and-control-flow.md", "pantry_flow", basics::data_and_control_flow),
        ("03-values-and-storage.md", "pantry_delivery", basics::values_and_storage),
        (
            "04-traits-generics-and-overloads.md",
            "pantry_labels",
            interfaces::traits_generics_and_overloads,
        ),
        ("05-resource-lifetimes.md", "pantry_stall", interfaces::resource_lifetimes),
        ("06-async-and-tasks.md", "pantry_kitchen", concurrency::async_and_tasks),
        (
            "07-threads-and-shared-state.md",
            "pantry_carts",
            concurrency::threads_and_shared_state,
        ),
        ("08-contracts-and-trust.md", "pantry_crates", interfaces::contracts_and_trust),
    ];

    for (page, name, steps) in pages {
        let project = guide.new_project(name)?;

        guide.follow(&format!("bray-for-rust-developers/{page}"), |lesson| steps(lesson, project))?;
    }

    Ok(())
}
