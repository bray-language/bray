use super::super::lesson::Lesson;
use super::super::project::Project;

pub(super) fn build_and_organize(lesson: &mut Lesson, mut project: Project) -> Result<(), String> {
    project.main()?.set(lesson.bray()?);
    lesson.prints(&project)?;
    lesson.repeats(&project)?;
    lesson.repeats(&project)?;

    project.main()?.replace_declaration("func main", &lesson.bray()?)?;
    project.main()?.add_after("func add", &lesson.bray()?)?;
    lesson.answers(&project, "Stock is ready");

    for _ in 0..4 {
        lesson.repeats(&project)?;
    }

    let mut writer = project.clone();

    writer.add("src/message.bray", format!("module message;\n\n{}", lesson.bray()?));

    lesson.accepts(&writer);

    let mut short = project.clone();

    short.main()?.replace("amount = 2", "amount = 1")?;
    lesson.prints(&short)?;

    project.add("src/inventory.bray", lesson.bray()?);
    project.main()?.set(lesson.bray()?);
    lesson.prints(&project)?;
    lesson.repeats(&project)?;
    lesson.repeats(&project)?;

    move_to_library(lesson, project)
}

fn move_to_library(lesson: &mut Lesson, mut project: Project) -> Result<(), String> {
    const LIBRARY: &str = "stock/src/inventory.bray";
    const TESTS: &str = "tests/inventory.bray";

    project.rename(lesson.text()?.trim_end(), lesson.text()?.trim_end())?;
    lesson.repeats(&project)?;
    project.file(LIBRARY)?.replace_declaration("func low", &lesson.bray()?)?;

    project.file("bray-workspace.json")?.replace_lines(
        "\"packages\": [\n  {\n    \"path\": \".\",\n    \"role\": \"root\",\n    \"features\": []\n  }\n]",
        &lesson.json()?,
    )?;

    project.add("stock/bray-package.json", lesson.json()?);
    project.add("bray-package.json", lesson.json()?);

    // The folder for the tests exists from now on, but a project here only consists of files.
    project.add("tests/README.md", "");
    project.main()?.set(lesson.bray()?);
    lesson.prints(&project)?;
    lesson.repeats(&project)?;
    lesson.repeats(&project)?;

    let mut direct = project.clone();

    direct.main()?.replace("using internal stock.inventory.low;\n", "")?;

    lesson.refuses(&direct, "stock.inventory.low");

    direct.main()?.replace_lines(
        "if stock.inventory.low(item)\n{\n    std.io.print_line(\"Low stock\");\n}\nelse\n{\n    std.io.print_line(\"Stock is ready\");\n}",
        &lesson.bray()?,
    )?;

    lesson.answers(&direct, "Stock is ready");
    lesson.repeats(&project)?;

    project.add(TESTS, lesson.bray()?);
    lesson.passes(&project);
    lesson.repeats(&project)?;

    project
        .file(TESTS)?
        .replace_lines("stock.inventory.add(&mut oats, amount = 2);", &lesson.bray()?)?;

    lesson.fails_tests(&project, "expected 3, but found 2");

    Ok(())
}

pub(super) fn data_and_control_flow(lesson: &mut Lesson, mut project: Project) -> Result<(), String> {
    project.main()?.set(lesson.bray()?);
    lesson.prints(&project)?;

    let mut threshold = project.clone();

    threshold.main()?.append_to("func main", &lesson.bray()?)?;
    threshold.main()?.append_to("func main", "std.io.print_line(threshold);")?;
    lesson.answers(&threshold, "3");

    lesson.repeats(&project)?;
    project.main()?.append_to("func main", &lesson.bray()?)?;
    lesson.prints(&project)?;
    lesson.repeats(&project)?;

    let mut binding = project.clone();

    binding.main()?.replace("status matches Low(_)", lesson.bray()?.trim_end())?;

    lesson.refuses(&binding, "error");

    project.main()?.append_to("func main", &lesson.bray()?)?;
    lesson.adds(&project)?;

    project.main()?.append(&lesson.bray()?);
    project.main()?.append_to("func main", &lesson.bray()?)?;
    lesson.adds(&project)?;

    project.main()?.append(&lesson.bray()?);
    project.main()?.append_to("func main", &lesson.bray()?)?;
    lesson.adds(&project)?;
    lesson.repeats(&project)?;

    project.main()?.append(&lesson.bray()?);
    project.main()?.append_to("func main", &lesson.bray()?)?;
    lesson.adds(&project)?;

    project.main()?.append_to("func main", &lesson.bray()?)?;
    lesson.adds(&project)?;

    let mut nested = project.clone();

    nested.main()?.replace(
        "caught_error matches Ok(Error(_))",
        &format!("caught_error matches {}", lesson.bray()?.trim_end()),
    )?;

    lesson.answers(&nested, "The error remains a value");

    project.main()?.append(&lesson.bray()?);
    project.main()?.append_to("func main", &lesson.bray()?)?;
    lesson.adds(&project)?;
    lesson.prints(&project)?;

    lesson.repeats(&project)?;

    project
        .main()?
        .replace("= load_status(quantity = -1)", &format!("= {}", lesson.bray()?.trim_end()))?;

    lesson.answers(
        &project,
        "Rice not found\noats\nThe error remains a value\nRecovered from a panic",
    );

    Ok(())
}

pub(super) fn values_and_storage(lesson: &mut Lesson, mut project: Project) -> Result<(), String> {
    project.main()?.set(lesson.bray()?);
    lesson.prints(&project)?;

    project.main()?.append(&lesson.bray()?);
    project.main()?.append_to("func main", &lesson.bray()?)?;
    lesson.adds(&project)?;

    project.main()?.append(&lesson.bray()?);
    project.main()?.append_to("func main", &lesson.bray()?)?;
    lesson.adds(&project)?;

    project.main()?.append(&lesson.bray()?);
    project.main()?.append_to("func main", &lesson.bray()?)?;
    lesson.adds(&project)?;

    project.main()?.append(&lesson.bray()?);
    project.main()?.append_to("func main", &lesson.bray()?)?;
    lesson.adds(&project)?;

    project.main()?.insert_after("using std.io;", &lesson.bray()?)?;
    project.main()?.append_to("func main", &lesson.bray()?)?;
    lesson.adds(&project)?;

    project.main()?.append_to("func main", &lesson.bray()?)?;
    lesson.adds(&project)?;

    project.main()?.append_to("func main", &lesson.bray()?)?;
    lesson.adds(&project)?;

    let mut late = project.clone();
    let report = lesson.bray()?;

    project.main()?.insert_paragraph_before("for item in move delivery", &report)?;

    lesson.prints(&project)?;

    late.main()?.append_to("func main", &report)?;
    lesson.refuses(&late, "error E7035");

    Ok(())
}
