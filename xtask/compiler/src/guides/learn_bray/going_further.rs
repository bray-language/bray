use super::super::check::Expected;
use super::super::lesson::Lesson;
use super::super::project::Project;

const CARTS: &str = "src/carts.bray";
const FILES: &str = "src/files.bray";
const LOG: &str = "src/log.bray";
const TESTS: &str = "tests/log.bray";
const WEIGHT: &str = "src/weight.bray";

pub(super) fn traits_and_generics(lesson: &mut Lesson, mut project: Project) -> Result<Project, String> {
    project
        .file(TESTS)?
        .replace_lines("std.testing.assert_equal(&delivery.goods.name(), &\"oats\");", &lesson.bray()?)?;

    lesson.rejects_tests(&project)?;

    project.file(LOG)?.replace_lines("union Goods", &lesson.bray()?)?;
    project.file(LOG)?.insert_before("using core.numeric;", "using core.format;")?;
    lesson.passes(&project);

    project.add(WEIGHT, lesson.bray()?);
    project.file(WEIGHT)?.append(&lesson.bray()?);
    project.file(LOG)?.take("func weight")?;
    project.file(LOG)?.add_after("struct Delivery", &lesson.bray()?)?;
    project.file(LOG)?.insert_after("using std.collection;", "using weight;")?;
    lesson.accepts(&project);

    project.file(WEIGHT)?.append(&lesson.bray()?);
    lesson.rejects(&project)?;

    project
        .file(WEIGHT)?
        .replace_declaration("func total_weight", &lesson.bray()?)?;

    project.main()?.replace_declaration("func print_report", &lesson.bray()?)?;
    project.main()?.insert_after("using std.process;", "using weight;")?;
    lesson.answers(&project, "Cleo: 1\nThe donkey carries 761 pounds");

    let mut texts = project.clone();

    texts
        .main()?
        .replace("total_weight(&report.deliveries)", "total_weight(&report.problems)")?;

    lesson.rejects(&texts)?;

    let mut pair = project.clone();

    pair.file(WEIGHT)?.append(&lesson.bray()?);
    lesson.accepts(&pair);

    let mut mixed = project.clone();

    mixed.arguments = Vec::new();
    mixed.file(WEIGHT)?.append(&lesson.bray()?);
    mixed.file(WEIGHT)?.insert_after("using std.collection;", "using std.io;")?;
    mixed.main()?.prepend_to("func main", &lesson.bray()?)?;
    lesson.prints(&mixed)?;

    lesson.shows(project.file(WEIGHT)?)?;
    lesson.shows(project.file(LOG)?)?;

    let mut exercises = project.clone();

    exercises.file(WEIGHT)?.append(&lesson.bray()?);
    exercises.file(LOG)?.replace_lines("struct Delivery", &lesson.bray()?)?;

    exercises.file(TESTS)?.insert_after(
        "std.testing.assert_equal(&delivery.sacks, &3);",
        &format!("\n{}", lesson.bray()?),
    )?;

    exercises.file(WEIGHT)?.append(&lesson.bray()?);
    exercises.file(LOG)?.append(&lesson.bray()?);
    lesson.passes(&exercises);

    Ok(project)
}

pub(super) fn cleanup_and_tasks(
    lesson: &mut Lesson,
    mut project: Project,
    errands: Project,
) -> Result<Project, String> {
    project.file(FILES)?.insert_before("using std.fs;", "using std.collection;")?;
    project.file(FILES)?.append(&lesson.bray()?);
    lesson.rejects(&project)?;

    project.file(FILES)?.replace_lines("return Ok(unit);", &lesson.bray()?)?;
    lesson.accepts(&project);

    project
        .file(FILES)?
        .replace_declaration("internal func write_lines", &lesson.bray()?)?;

    project.main()?.replace_lines(
        "for (customer, sacks) in log.count_sacks(&report.deliveries)\n{\n    std.io.print_line(f\"{customer}: {sacks}\");\n}",
        &lesson.bray()?,
    )?;

    lesson.prints(&project)?;
    lesson.writes("report.txt")?;
    lesson.passes(&project);

    let errands = run_errands(lesson, errands)?;

    lesson.shows(project.file(FILES)?)?;
    lesson.shows(project.main()?)?;

    solve_errands(lesson, errands)?;
    number_reports(lesson, project.clone())?;

    Ok(project)
}

fn run_errands(lesson: &mut Lesson, mut errands: Project) -> Result<Project, String> {
    errands.main()?.set(lesson.bray()?);
    lesson.prints(&errands)?;

    errands.main()?.replace_declaration("async func main", &lesson.bray()?)?;
    lesson.prints(&errands)?;

    let mut outcome = errands.clone();

    outcome.main()?.append_to(
        "async func main",
        &lesson
            .bray()?
            .replace("first.join()", "deliver(\"Cleo\", seconds = 0).start().join()"),
    )?;

    lesson.answers(&outcome, "Back after 0 seconds");

    let mut lost = errands.clone();

    lost.main()?.replace("    let bo: i64 = try await second.join();\n", "")?;
    lost.main()?.replace("{ada + bo}", "{ada}")?;
    lost.main()?.replace("seconds = 1)", "seconds = 10)")?;
    lesson.prints(&lost)?;

    errands.main()?.append(&lesson.bray()?);

    let together = lesson.bray()?;

    errands.main()?.append_to("async func main", &together)?;
    lesson.rejects(&errands)?;

    errands.main()?.replace_lines(&together, &lesson.bray()?)?;
    lesson.adds(&errands)?;
    lesson.shows(errands.main()?)?;

    Ok(errands)
}

fn solve_errands(lesson: &mut Lesson, mut errands: Project) -> Result<(), String> {
    let mut barn = errands.clone();

    barn.main()?.append(&lesson.bray()?);

    barn.main()?
        .prepend_to("async func main", "let barn: Barn =\n{\n    name = \"barn\",\n};")?;

    lesson.answers(&barn, "The door is closed");

    errands
        .main()?
        .replace_declaration("async func main", "async func main()\n{\n}\n")?;

    errands.main()?.append_to("async func main", &lesson.bray()?)?;
    errands.main()?.insert_before("using std.io;", "using std.collection;")?;

    // The order of the lines can change each time.
    lesson.check(&errands, "run", Expected::Success);

    Ok(())
}

fn number_reports(lesson: &mut Lesson, mut project: Project) -> Result<(), String> {
    let mut careless = project.clone();

    careless
        .file(FILES)?
        .replace("try file.write_all(line.as_bytes());", "_ = file.write_all(line.as_bytes());\n")?;

    lesson.accepts(&careless);

    project.main()?.replace_lines(
        "for name in names.*\n{\n    match files.read_text(name)\n    {\n        case Ok(text) { print_report(text); }\n        case Error(error) { std.io.print_line(files.explain(error)); }\n    }\n}",
        &lesson.bray()?,
    )?;

    project
        .main()?
        .replace("(pos text: string)", "(pos text: string, file_name: string)")?;

    project.main()?.replace("&\"report.txt\"", "&file_name")?;

    project.main()?.replace(
        "\"The sacks for each customer are in report.txt\"",
        "f\"The sacks for each customer are in {file_name}\"",
    )?;

    project.add("more.txt", "Dora, oats, 2\n");
    project.arguments = vec!["orders.txt", "more.txt"];

    lesson.answers(
        &project,
        "Dora pays 6\nThe sacks for each customer are in report-2.txt\nThe donkey carries 110 pounds",
    );

    lesson.leaves("report-2.txt", "Dora: 2\n");

    Ok(())
}

pub(super) fn contracts_and_trust(lesson: &mut Lesson, mut project: Project) -> Result<(), String> {
    project.file(CARTS)?.add_before("mut func load", &lesson.bray()?)?;

    project
        .file(CARTS)?
        .replace_lines("struct Cart\n    requires(self.loaded <= CART_SIZE)", &lesson.bray()?)?;

    project.file(CARTS)?.replace_lines(
        "mut func load(pos sacks: i32)\n    requires(sacks <= CART_SIZE - self.loaded)\n    ensures(self.loaded == old.self.loaded + sacks)",
        &lesson.bray()?,
    )?;

    project
        .file(CARTS)?
        .insert_after("module carts;", &format!("\n{}", lesson.bray()?))?;

    project.file(CARTS)?.append(&lesson.bray()?);
    lesson.rejects(&project)?;

    project.file(LOG)?.replace_lines("struct Delivery", &lesson.bray()?)?;
    lesson.rejects(&project)?;

    project
        .file(LOG)?
        .replace_lines("mut func add(pos more: i32)", &lesson.bray()?)?;

    project.file(LOG)?.insert_after("Incomplete;", &lesson.bray()?)?;
    project.file(LOG)?.replace_declaration("func read_line", &lesson.bray()?)?;

    project
        .file(LOG)?
        .insert_after("case Incomplete { yield \"something is missing\"; }", &lesson.bray()?)?;

    lesson.accepts(&project);

    project.main()?.insert_after(
        "std.io.print_line(f\"The donkey carries {scale.units.pounds(kilograms): precision = 0} pounds\");",
        &lesson.bray()?,
    )?;

    project.main()?.insert_before("using files;", "using carts;")?;

    let orders = format!("{}{}", project.file("orders.txt")?.text(), lesson.text()?);

    project.add("orders.txt", orders);
    lesson.prints(&project)?;

    project.file(CARTS)?.add_before("struct Cart", &lesson.bray()?)?;

    project
        .file(CARTS)?
        .replace_lines("requires(sacks >= 0, sacks <= CART_SIZE - self.loaded)", &lesson.bray()?)?;

    let mut home = project.clone();

    home.arguments = Vec::new();
    home.main()?.append(&lesson.bray()?);
    home.main()?.prepend_to("func main", "carry_home(3);")?;
    lesson.answers(&home, "Carrying 3 sacks home\nWhich file should I read?");
    home.main()?.replace("carry_home(3)", "carry_home(7)")?;
    lesson.panics(&home, "The donkey carries at most five sacks");

    lesson.shows(project.file(CARTS)?)?;
    lesson.shows(project.file(LOG)?)?;
    lesson.shows(project.main()?)?;
    lesson.prints(&project)?;

    project.file(TESTS)?.append(&lesson.bray()?);
    project.file(TESTS)?.append(&lesson.bray()?);
    project.file(TESTS)?.insert_before("using log;", "using carts;")?;
    lesson.passes(&project);

    Ok(())
}
