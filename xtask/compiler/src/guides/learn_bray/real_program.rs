use super::super::lesson::Lesson;
use super::super::project::Project;

/// The declarations that move to `src/log.bray`, in the order of the page.
const LOG_DECLARATIONS: [&str; 9] = [
    "union Goods",
    "struct Delivery",
    "union LineError",
    "func read_log",
    "func count_sacks",
    "func read_line",
    "func read_sacks",
    "func split_line",
    "func read_goods",
];

pub(super) fn files_modules_and_packages(lesson: &mut Lesson, mut project: Project) -> Result<Project, String> {
    project.add("src/log.bray", lesson.bray()?);
    project.add("src/carts.bray", "module carts;\n");

    for (path, declarations) in [
        ("src/log.bray", LOG_DECLARATIONS.as_slice()),
        ("src/carts.bray", &["const CART_SIZE", "struct Cart"]),
    ] {
        for declaration in declarations {
            let text = project.main()?.take(declaration)?;

            project.file(path)?.append(&text);
        }
    }

    lesson.rejects(&project)?;

    let log = project.main()?.take("const LOG")?;

    project
        .main()?
        .set(format!("module app;\n\n{}\n{log}\n{}", lesson.bray()?, lesson.bray()?));

    lesson.accepts(&project);

    project.add("orders.txt", lesson.text()?);
    project.add("src/files.bray", lesson.bray()?);

    let print_bill = project.main()?.take("func print_bill")?;

    project
        .main()?
        .set(format!("module app;\n\n{}\n{}\n{print_bill}", lesson.bray()?, lesson.bray()?));

    project.arguments = vec!["orders.txt"];
    lesson.prints(&project)?;

    let mut missing = project.clone();

    missing.arguments = vec!["nope.txt"];
    lesson.prints(&missing)?;
    missing.arguments = Vec::new();
    lesson.prints(&missing)?;

    project.add("scale/src/units.bray", lesson.bray()?);
    project.add("scale/bray-package.json", lesson.json()?);

    project.file("bray-workspace.json")?.replace_lines(
        "\"packages\": [\n  {\n    \"path\": \".\",\n    \"role\": \"root\",\n    \"features\": []\n  }\n]",
        &lesson.json()?,
    )?;

    project
        .file("bray-package.json")?
        .replace_lines("\"dependencies\": [],", &lesson.json()?)?;

    project.main()?.insert_after("using log;", &lesson.bray()?)?;
    project.main()?.replace_declaration("func print_report", &lesson.bray()?)?;
    lesson.adds(&project)?;

    let mut hidden = project.clone();

    hidden
        .main()?
        .replace("scale.units.pounds(kilograms)", "scale.units.POUNDS_PER_KILOGRAM")?;

    lesson.rejects(&hidden)?;

    hidden
        .main()?
        .insert_after("using scale.units;", "using internal scale.units.POUNDS_PER_KILOGRAM;")?;

    lesson.accepts(&hidden);

    lesson.shows(project.main()?)?;
    lesson.shows(project.file("src/log.bray")?)?;
    lesson.shows(project.file("src/carts.bray")?)?;
    lesson.prints(&project)?;

    let mut exercises = project.clone();

    exercises.file("scale/src/units.bray")?.append(&lesson.bray()?);

    exercises
        .main()?
        .insert_paragraph_before("match files.read_text(name)", &lesson.bray()?)?;

    exercises
        .file("src/log.bray")?
        .insert_after("number += 1;", &format!("\n{}", lesson.bray()?))?;

    exercises.add("orders.txt", "\n  \nBo, hay\n");

    lesson.answers(
        &exercises,
        "orders.txt\nLine 3: something is missing\nThe donkey carries 0 pounds",
    );

    Ok(project)
}

pub(super) fn tests(lesson: &mut Lesson, mut project: Project) -> Result<Project, String> {
    const TESTS: &str = "tests/log.bray";
    const LOG: &str = "src/log.bray";

    project.add("bray-package.json", lesson.json()?);
    project.add(TESTS, lesson.bray()?);
    lesson.tests(&project)?;

    let mut wrong = project.clone();

    wrong.file(TESTS)?.replace("&3)", "&4)")?;
    lesson.fails(&wrong, "expected 4, but found 3")?;

    project.file(TESTS)?.append(&lesson.bray()?);
    lesson.fails(&project, "expected \"oats\", but found \"Oats\"")?;

    project.file(LOG)?.replace_lines("return match text", &lesson.bray()?)?;
    lesson.passes(&project);

    project.file(LOG)?.replace_declaration("func read_log", &lesson.bray()?)?;
    project.file(LOG)?.replace("using std.io;\n", "")?;
    project.main()?.replace_declaration("func print_report", &lesson.bray()?)?;
    lesson.answers(&project, "Cleo: 1\nThe donkey carries 761 pounds");

    project.file(TESTS)?.append(&lesson.bray()?);
    project.file(TESTS)?.append(&lesson.bray()?);

    let mut helper = project.clone();

    helper.file(TESTS)?.append(&lesson.bray()?);

    let failure = lesson.text()?;

    lesson.fails_tests(&helper, &failure);
    helper.file(TESTS)?.replace("'few'", "'many'")?;
    lesson.passes(&helper);

    lesson.shows(project.file(TESTS)?)?;
    lesson.shows(project.file(LOG)?)?;
    lesson.tests(&project)?;

    let mut exercises = project.clone();

    exercises.file(TESTS)?.append(&lesson.bray()?);
    exercises.file(TESTS)?.append(&lesson.bray()?);
    exercises.file(TESTS)?.append(&lesson.bray()?);

    exercises
        .file(TESTS)?
        .insert_after("using log;", "using scale.units;\nusing std.collection;")?;

    // The second exercise needs the variant from an exercise in part 7.
    exercises.file(LOG)?.insert_after("Incomplete;", "NoSacks;")?;

    exercises.file(LOG)?.insert_after(
        "case Incomplete { yield \"something is missing\"; }",
        "case NoSacks { yield \"an order needs at least one sack\"; }",
    )?;

    exercises
        .file(LOG)?
        .insert_paragraph_before("return Ok(sacks);", "if sacks < 1\n{\n    return Error(NoSacks);\n}\n")?;

    lesson.passes(&exercises);

    Ok(project)
}
