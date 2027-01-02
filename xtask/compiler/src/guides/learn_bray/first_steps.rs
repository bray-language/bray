use super::super::check::Expected;
use super::super::lesson::Lesson;
use super::super::project::{NEW_PROJECT, Project};

pub(super) fn run_your_first_program(lesson: &mut Lesson, mut project: Project) -> Result<(), String> {
    let version = lesson.text()?;

    lesson.check(&project, "--version", Expected::Output(version));

    if lesson.text()?.lines().ne(NEW_PROJECT) {
        return Err(format!("`bray init` creates these files: {}", NEW_PROJECT.join(", ")));
    }

    lesson.shows(project.main()?)?;
    lesson.check(&project, "run", Expected::Output(String::new()));

    project.main()?.set(lesson.bray()?);
    lesson.prints(&project)?;

    let print = "std.io.print_line(\"The donkey is awake.\");";
    let mut commented = project.clone();

    commented.main()?.replace_lines(print, &lesson.bray()?)?;
    lesson.accepts(&commented);

    let mut misspelled = project.clone();

    misspelled.main()?.replace_lines(print, &lesson.bray()?)?;
    lesson.rejects(&misspelled)?;

    let mut unfinished = project.clone();

    unfinished.main()?.replace(print, print.trim_end_matches(';'))?;
    lesson.rejects(&unfinished)?;

    project.main()?.replace_lines(print, &lesson.bray()?)?;
    lesson.answers(&project, "The donkey is awake. It wants breakfast.");

    Ok(())
}

pub(super) fn values_numbers_and_text(lesson: &mut Lesson, mut project: Project) -> Result<(), String> {
    project.main()?.set(lesson.bray()?);
    lesson.prints(&project)?;

    project
        .main()?
        .insert_after("let sacks: i32 = 3;", &format!("\n{}", lesson.bray()?))?;

    lesson.rejects(&project)?;

    project.main()?.replace_lines("let sacks: i32 = 3;", &lesson.bray()?)?;
    lesson.prints(&project)?;

    project.main()?.append_to("func main", &lesson.bray()?)?;
    lesson.adds(&project)?;

    let mut increment = project.clone();

    increment.main()?.append_to("func main", &lesson.bray()?)?;
    lesson.rejects(&increment)?;

    project.main()?.add_before("func main", &lesson.bray()?)?;

    project
        .main()?
        .replace_lines("let weight: i32 = sacks * 25;", &lesson.bray()?)?;

    project.main()?.replace_lines(
        "let full_carts: i32 = waiting / 10;\nlet left_over: i32 = waiting % 10;",
        &lesson.bray()?,
    )?;

    lesson.accepts(&project);

    let mut visits = project.clone();

    visits.main()?.append_to("func main", &lesson.bray()?)?;
    lesson.stops(&visits)?;

    project.main()?.append_to("func main", &lesson.bray()?)?;
    lesson.rejects(&project)?;

    project
        .main()?
        .replace_lines("let total: r64 = sacks * price;", &lesson.bray()?)?;

    lesson.adds(&project)?;

    project
        .main()?
        .replace_lines("std.io.print_line(f\"Total: {total}\");", &lesson.bray()?)?;

    lesson.adds(&project)?;

    project.main()?.insert_before("let mut sacks: i32 = 3;", &lesson.bray()?)?;

    project
        .main()?
        .replace_lines("std.io.print_line(f\"Ada ordered {sacks} sacks\");", &lesson.bray()?)?;

    project.main()?.append_to("func main", &lesson.bray()?)?;
    lesson.adds(&project)?;

    project.main()?.append_to("func main", &lesson.bray()?)?;
    lesson.adds(&project)?;

    lesson.shows(project.main()?)?;
    lesson.prints(&project)?;

    project.main()?.append_to("func main", &lesson.bray()?)?;
    project.main()?.append_to("func main", "std.io.print_line(carts);")?;
    lesson.answers(&project, "2");

    Ok(())
}

pub(super) fn functions_and_contracts(lesson: &mut Lesson, mut project: Project) -> Result<(), String> {
    project.main()?.set(lesson.bray()?);
    lesson.prints(&project)?;

    project.main()?.append(&lesson.bray()?);
    project.main()?.append_to("func main", &lesson.bray()?)?;
    lesson.adds(&project)?;

    let mut unnamed = project.clone();

    unnamed.main()?.replace("sacks = 4", "4")?;
    lesson.rejects(&unnamed)?;

    project.main()?.append(&lesson.bray()?);
    project.main()?.append_to("func main", &lesson.bray()?)?;
    lesson.adds(&project)?;

    let mut silent = project.clone();

    silent.main()?.replace("return sacks * SACK_WEIGHT", "sacks * SACK_WEIGHT")?;
    lesson.rejects(&silent)?;

    let mut ignored = project.clone();

    ignored.main()?.append_to("func main", "weight(4);")?;
    lesson.accepts(&ignored);
    lesson.remarks("weight(4);");

    project.main()?.append(&lesson.bray()?);
    project.main()?.append_to("func main", &lesson.bray()?)?;
    lesson.adds(&project)?;

    project.main()?.append(&lesson.bray()?);
    project.main()?.replace_declaration("func load", &lesson.bray()?)?;

    let mut overloaded = project.clone();

    overloaded.main()?.append_to("func main", &lesson.bray()?)?;
    lesson.rejects(&overloaded)?;

    project.main()?.append_to("func main", &lesson.bray()?)?;
    lesson.adds(&project)?;

    let mut overloaded = project.clone();

    overloaded.main()?.replace("let bo: i32 = 5;", "let bo: i32 = 7;")?;
    lesson.rejects(&overloaded)?;

    project.main()?.append(&lesson.bray()?);
    project.main()?.append_to("func main", &lesson.bray()?)?;
    lesson.rejects(&project)?;

    project.main()?.replace_declaration("func order_from_cleo", &lesson.bray()?)?;

    lesson.adds(&project)?;

    let mut broken = project.clone();

    broken.main()?.replace("return 6;", "return 60;")?;
    lesson.rejects(&broken)?;

    lesson.shows(project.main()?)?;
    lesson.prints(&project)?;

    let mut carts = project.clone();

    carts.main()?.append(&lesson.bray()?);

    carts.main()?.append_to("func main", "std.io.print_line(carts_needed(12));")?;

    lesson.answers(&carts, "2");

    project.main()?.replace_declaration("func load", &lesson.bray()?)?;
    lesson.refuses(&project, "error E7149");

    project.main()?.replace_declaration("func order_from_cleo", &lesson.bray()?)?;

    lesson.accepts(&project);

    Ok(())
}

pub(super) fn decisions_and_loops(lesson: &mut Lesson, mut project: Project) -> Result<(), String> {
    project.main()?.set(lesson.bray()?);
    lesson.prints(&project)?;

    let mut number = project.clone();

    number.main()?.replace("if sacks == 0", "if sacks")?;
    lesson.rejects(&number)?;

    project.main()?.append(&lesson.bray()?);

    project
        .main()?
        .replace_lines("std.io.print_line(f\"Off we go with {sacks} sacks\");", &lesson.bray()?)?;

    lesson.rejects(&project)?;

    project.main()?.replace_lines("if sacks == 0", &lesson.bray()?)?;
    lesson.prints(&project)?;

    project.main()?.append(&lesson.bray()?);
    project.main()?.append_to("func main", &lesson.bray()?)?;
    lesson.adds(&project)?;

    project.main()?.append_to("func main", &lesson.bray()?)?;
    lesson.adds(&project)?;

    let mut unnamed = project.clone();

    unnamed.main()?.append_to("func main", &lesson.bray()?)?;
    lesson.accepts(&unnamed);

    project.main()?.append(&lesson.bray()?);
    project.main()?.append_to("func main", &lesson.bray()?)?;
    lesson.adds(&project)?;

    project.main()?.replace_declaration("func load", &lesson.bray()?)?;
    project.main()?.append_to("func main", &lesson.bray()?)?;
    lesson.adds(&project)?;

    lesson.shows(project.main()?)?;
    lesson.prints(&project)?;

    let mut walk = project.clone();

    walk.main()?.append_to("func main", &lesson.bray()?)?;
    lesson.answers(&walk, "stop and eat");

    project.main()?.append(&lesson.bray()?);
    project.main()?.append_to("func main", "std.io.print_line(add_up());")?;
    lesson.answers(&project, "5050");

    Ok(())
}
