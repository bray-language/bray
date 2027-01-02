use super::super::lesson::Lesson;
use super::super::project::Project;

pub(super) fn async_and_tasks(lesson: &mut Lesson, mut project: Project) -> Result<(), String> {
    const MAIN: &str = "async func main";

    project.main()?.set(lesson.bray()?);
    lesson.prints(&project)?;

    for _ in 0..2 {
        project.main()?.append(&lesson.bray()?);
        project.main()?.append_to(MAIN, &lesson.bray()?)?;
        lesson.adds(&project)?;
    }

    project.main()?.append_to(MAIN, &lesson.bray()?)?;
    lesson.adds(&project)?;

    project.main()?.append(&lesson.bray()?);
    project.main()?.insert_before("using std.task;", &lesson.bray()?)?;
    project.main()?.append_to(MAIN, &lesson.bray()?)?;
    lesson.adds(&project)?;

    project.main()?.append_to(MAIN, &lesson.bray()?)?;
    lesson.adds(&project)?;

    project.main()?.append(&lesson.bray()?);
    project.main()?.append_to(MAIN, &lesson.bray()?)?;
    lesson.rejects(&project)?;

    project
        .main()?
        .replace_lines("shelf.trays += 1;\n\ntry await filling.join();", &lesson.bray()?)?;

    lesson.adds(&project)?;
    lesson.prints(&project)?;

    project.main()?.append(&lesson.bray()?);

    project.main()?.append(
        "async func weigh_both() -> Result<i32, KitchenError>\n{\n    let full: Task<Result<i32, KitchenError>> = weigh(2).start();\n    let empty: Task<Result<i32, KitchenError>> = weigh(0).start();\n    let full_cups: i32 = try try await full.join();\n    let empty_cups: i32 = try try await empty.join();\n\n    return Ok(full_cups + empty_cups);\n}\n",
    );

    project.main()?.append_to(MAIN, &lesson.bray()?)?;
    lesson.answers(&project, "A pot is empty");
    project.main()?.replace("try try await empty", "try await empty")?;
    lesson.refuses(&project, "error E7001");

    Ok(())
}

pub(super) fn threads_and_shared_state(lesson: &mut Lesson, mut project: Project) -> Result<(), String> {
    const END: &str = "return Ok(unit);";

    project.main()?.set(lesson.bray()?);
    lesson.prints(&project)?;

    project.main()?.insert_after("using std.io;", &lesson.bray()?)?;
    project.main()?.append(&lesson.bray()?);
    project.main()?.insert_paragraph_before(END, &lesson.bray()?)?;
    lesson.adds(&project)?;

    let mut unfinished = project.clone();

    unfinished.main()?.replace("\n    guard.keep();\n", "")?;
    lesson.refuses(&unfinished, "error E7125");

    project.main()?.append(&lesson.bray()?);
    project.main()?.insert_paragraph_before(END, &lesson.bray()?)?;
    lesson.adds(&project)?;
    lesson.remarks("cleanup failed");

    let mut interrupted = project.clone();

    interrupted.main()?.replace("    recount(7);\n", "")?;
    lesson.stops(&interrupted)?;

    project.main()?.append(&lesson.bray()?);
    lesson.rejects(&project)?;

    project.main()?.replace_lines(
        "change.arrived = arrived;\nchange.ordered = arrived + missing;",
        &lesson.bray()?,
    )?;

    lesson.accepts(&project);

    project.main()?.insert_before("using std.io;", "using core.run;")?;
    project.main()?.append(&lesson.bray()?);
    project.main()?.insert_paragraph_before(END, &lesson.bray()?)?;
    lesson.adds(&project)?;

    project.main()?.append(&lesson.bray()?);

    let blocking = lesson.bray()?;

    project.main()?.insert_paragraph_before(END, &blocking)?;
    lesson.rejects(&project)?;

    project.main()?.replace_lines(&blocking, &lesson.bray()?)?;

    project
        .main()?
        .replace_lines("func main() -> Result<unit, std.thread.ThreadError>", &lesson.bray()?)?;

    lesson.adds(&project)?;
    lesson.prints(&project)?;

    project.main()?.append(&lesson.bray()?);
    project.main()?.insert_paragraph_before(END, &lesson.bray()?)?;
    lesson.refuses(&project, "error E7036");

    project.main()?.replace("    try try await first.join();\n", "")?;

    project.main()?.insert_paragraph_before(
        "let second: Task<Result<unit, std.thread.ThreadError>> = std.thread.run<&mut i32, unit>(",
        "try try await first.join();",
    )?;

    lesson.answers(&project, "Sacks left: 2");

    Ok(())
}
