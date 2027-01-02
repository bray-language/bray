use super::super::lesson::Lesson;
use super::super::project::Project;

pub(super) fn traits_generics_and_overloads(lesson: &mut Lesson, mut project: Project) -> Result<(), String> {
    project.main()?.set(lesson.bray()?);
    lesson.prints(&project)?;

    for _ in 0..3 {
        project.main()?.append(&lesson.bray()?);
        project.main()?.append_to("func main", &lesson.bray()?)?;
        lesson.adds(&project)?;
    }

    project.main()?.append_to("func main", &lesson.bray()?)?;
    lesson.adds(&project)?;

    for _ in 0..2 {
        project.main()?.append(&lesson.bray()?);
        project.main()?.append_to("func main", &lesson.bray()?)?;
        lesson.adds(&project)?;
    }

    lesson.prints(&project)?;

    let mut ambiguous = project.clone();

    ambiguous.main()?.append(&lesson.bray()?);
    ambiguous.main()?.insert_after("label_text,", "label_number,")?;

    ambiguous
        .main()?
        .replace_lines("std.io.print_line(label(&oats));", &lesson.bray()?)?;

    lesson.refuses(&ambiguous, "ambiguous");
    ambiguous.main()?.replace("    label_number,\n", "")?;
    ambiguous.main()?.replace("= label(&oats)", "= label_item(&oats)")?;
    lesson.answers(&ambiguous, "Packed and ready to ship");

    project.main()?.append_to("func main", "let slip: string = oats.render();")?;

    lesson.refuses(&project, "ambiguous");

    Ok(())
}

pub(super) fn resource_lifetimes(lesson: &mut Lesson, mut project: Project) -> Result<(), String> {
    project.main()?.set(lesson.bray()?);
    lesson.prints(&project)?;

    project.main()?.insert_after("using std.io;", &lesson.bray()?)?;
    project.main()?.append(&lesson.bray()?);
    lesson.rejects(&project)?;
    lesson.rejects(&project)?;

    project.main()?.append_to("struct PackingSlip", &lesson.bray()?)?;

    project.main()?.replace_lines(
        "try slip.add(\"rice: 3\");\n\nreturn Ok(unit);",
        &format!("try slip.add(\"rice: 3\");\n\n{}", lesson.bray()?),
    )?;

    project.main()?.append_to("func main", &lesson.bray()?)?;
    lesson.adds(&project)?;
    lesson.writes("slip.txt")?;

    project.main()?.append(&lesson.bray()?);
    project.main()?.append_to("func main", &lesson.bray()?)?;
    lesson.adds(&project)?;
    lesson.remarks("cleanup failed");

    let mut unsigned = project.clone();

    unsigned.main()?.replace("    delivery.sign();\n", "")?;
    lesson.refuses(&unsigned, "error E7125");

    project.main()?.append(&lesson.bray()?);
    project.main()?.append_to("func main", &lesson.bray()?)?;
    lesson.adds(&project)?;

    let mut note = project.clone();

    note.main()?.append(&lesson.bray()?);
    lesson.accepts(&note);

    project.main()?.insert_after("using std.path;", &lesson.bray()?)?;
    project.main()?.append(&lesson.bray()?);
    project.main()?.append_to("func main", &lesson.bray()?)?;
    lesson.rejects(&project)?;

    project.main()?.replace_lines("func main()", &lesson.bray()?)?;
    lesson.adds(&project)?;
    lesson.prints(&project)?;

    let mut missing = project.clone();

    missing.main()?.replace("\"slip.txt\"", "\"missing/slip.txt\"")?;
    missing.main()?.replace("\"Delivering\"", "\"Still delivering\"")?;
    lesson.answers(&missing, "Still delivering\nBack home: donkey\nClosing up");

    project.main()?.replace(
        "write_slip(pos path: &std.path.Path)",
        "write_slip(pos path: &std.path.Path, with_rice: bool)",
    )?;

    project
        .main()?
        .replace("write_slip(&path)", "write_slip(&path, with_rice = false)")?;

    project
        .main()?
        .insert_paragraph_before("try slip.add(\"rice: 3\");", &format!("\n{}", lesson.bray()?))?;

    lesson.refuses(&project, "error E7125");

    project.main()?.replace(
        "    {\n        return Ok(unit);\n    }\n\n    try slip",
        "    {\n        return slip.finish();\n    }\n\n    try slip",
    )?;

    lesson.answers(&project, "Closing up");
    lesson.leaves("slip.txt", "oats: 3\n");

    Ok(())
}

pub(super) fn contracts_and_trust(lesson: &mut Lesson, mut project: Project) -> Result<(), String> {
    project.main()?.set(lesson.bray()?);
    lesson.prints(&project)?;

    let mut full = project.clone();

    full.main()?.replace("count = 4", "count = 8")?;
    lesson.rejects(&full)?;

    project.main()?.append(&lesson.bray()?);
    project.main()?.append_to("func main", &lesson.bray()?)?;
    lesson.rejects(&project)?;

    project.main()?.replace_lines(
        "let more: usize = reserve(0, count = waiting, capacity = 10);",
        &format!("\n{}", lesson.bray()?),
    )?;

    lesson.adds(&project)?;

    project.main()?.append(&lesson.bray()?);

    project
        .main()?
        .replace_lines("requires(used <= capacity, count <= capacity - used)", &lesson.bray()?)?;

    lesson.answers(&project, "Too many sacks for one crate");

    let mut executed = project.clone();

    executed
        .main()?
        .replace("if waiting <= 10", "if fits(count = waiting, free = 10)")?;

    lesson.refuses(&executed, "error E7012");

    project.main()?.append(&lesson.bray()?);
    project.main()?.append_to("func main", &lesson.bray()?)?;
    lesson.adds(&project)?;

    let mut empty = project.clone();

    empty.main()?.replace("Crate<10>", "Crate<0>")?;
    lesson.rejects(&empty)?;

    project.main()?.append(&lesson.bray()?);
    project.main()?.append_to("func main", &lesson.bray()?)?;
    lesson.adds(&project)?;

    let crates = project.clone();

    trust_pointers(lesson, project)?;

    unpack(lesson, crates)
}

fn trust_pointers(lesson: &mut Lesson, mut project: Project) -> Result<(), String> {
    project.main()?.replace_lines("module app;", &lesson.bray()?)?;

    project.file("bray-workspace.json")?.replace_lines(
        "\"packages\": [\n  {\n    \"path\": \".\",\n    \"role\": \"root\",\n    \"features\": []\n  }\n]",
        &lesson.json()?,
    )?;

    project.main()?.insert_before("using std.io;", &lesson.bray()?)?;
    project.main()?.append(&lesson.bray()?);

    for _ in 0..3 {
        lesson.rejects(&project)?;
    }

    project.main()?.replace_declaration("trusted func read_code", &lesson.bray()?)?;

    project.main()?.append_to("func main", &lesson.bray()?)?;
    lesson.adds(&project)?;

    let mut null = project.clone();

    null.main()?
        .replace("read_code(pointer)}", "read_code(core.memory.null<u8>())}")?;

    lesson.refuses(&null, "error E7123");

    project.main()?.append(&lesson.bray()?);
    project.main()?.append_to("func main", &lesson.bray()?)?;
    lesson.adds(&project)?;
    lesson.prints(&project)?;

    project.main()?.replace("index = 2", "index = 3")?;
    lesson.refuses(&project, "error E7149");

    Ok(())
}

fn unpack(lesson: &mut Lesson, mut project: Project) -> Result<(), String> {
    project.main()?.append_to(
        "struct Crate",
        "mut func unpack(pos count: usize)\n    requires(count <= self.used)\n    ensures(self.used == old.self.used - count)\n{\n    self.used -= count;\n}",
    )?;

    project.main()?.append_to("func main", &lesson.bray()?)?;
    lesson.answers(&project, "The crate is full");
    project.main()?.replace("unpack(2)", "unpack(8)")?;
    lesson.refuses(&project, "error E7149");

    Ok(())
}
