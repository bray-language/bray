use super::super::lesson::Lesson;
use super::super::project::Project;

pub(super) fn structs_and_methods(lesson: &mut Lesson, mut project: Project) -> Result<Project, String> {
    project.main()?.set(lesson.bray()?);
    lesson.prints(&project)?;

    let mut incomplete = project.clone();

    incomplete.main()?.replace("        sacks = 3,\n", "")?;
    lesson.rejects(&incomplete)?;

    project.main()?.replace_lines(
        "let first: Delivery =\n{\n    customer = \"Ada\",\n    sacks = 3,\n};",
        &lesson.bray()?,
    )?;

    lesson.rejects(&project)?;

    project.main()?.replace_declaration("struct Delivery", &lesson.bray()?)?;
    lesson.prints(&project)?;

    project.main()?.replace_declaration("struct Delivery", &lesson.bray()?)?;
    project.main()?.append_to("func main", &lesson.bray()?)?;
    lesson.adds(&project)?;

    project.main()?.add_after("func weight", &lesson.bray()?)?;
    project.main()?.replace_lines("first.sacks += 2;", &lesson.bray()?)?;
    lesson.accepts(&project);

    project.main()?.insert_after("customer: string;", &lesson.bray()?)?;

    project.main()?.replace_lines(
        "std.io.print_line(f\"{first.customer} gets {first.sacks} sacks\");",
        &lesson.bray()?,
    )?;

    project.main()?.append_to("func main", &lesson.bray()?)?;
    lesson.prints(&project)?;

    project.main()?.add_after("struct Delivery", &lesson.bray()?)?;
    lesson.rejects(&project)?;

    project.main()?.replace_declaration("mut func load", &lesson.bray()?)?;
    project.main()?.append_to("func main", &lesson.bray()?)?;
    lesson.adds(&project)?;

    let mut overloaded = project.clone();

    overloaded.main()?.replace("cart.load(5);", "cart.load(7);")?;
    lesson.rejects(&overloaded)?;

    lesson.shows(project.main()?)?;
    lesson.prints(&project)?;

    let mut room = project.clone();

    room.main()?.append_to("struct Cart", &lesson.bray()?)?;
    room.main()?.append_to("func main", &lesson.bray()?)?;
    lesson.answers(&room, "Room for 1 more");

    let mut donkey = project.clone();

    donkey.main()?.append(&lesson.bray()?);
    lesson.accepts(&donkey);

    let promise = lesson.bray()?;
    let fill = lesson.bray()?;

    room.main()?.append_to("func main", &fill)?;
    lesson.refuses(&room, "error E7149");
    room.main()?.replace_declaration("func room", &promise)?;
    lesson.accepts(&room);

    Ok(project)
}

pub(super) fn unions_and_patterns(lesson: &mut Lesson, mut project: Project) -> Result<Project, String> {
    project.main()?.add_before("struct Delivery", &lesson.bray()?)?;
    project.main()?.replace_lines("goods: string = \"oats\";", &lesson.bray()?)?;

    project.main()?.replace_lines("goods = \"hay\",", &lesson.bray()?)?;
    lesson.rejects(&project)?;

    project.main()?.replace_declaration("union Goods", &lesson.bray()?)?;

    for delivery in ["first", "second"] {
        project.main()?.replace_lines(
            &format!("std.io.print_line(f\"{{{delivery}.customer}} gets {{{delivery}.sacks}} sacks of {{{delivery}.goods}}\");"),
            &lesson.bray()?,
        )?;
    }

    project.main()?.append_to("union Goods", &lesson.bray()?)?;
    project.main()?.replace_declaration("func weight", &lesson.bray()?)?;
    project.main()?.take("const SACK_WEIGHT")?;
    project.main()?.append_to("func main", &lesson.bray()?)?;
    lesson.adds(&project)?;

    project.main()?.insert_after("Hay;", &lesson.bray()?)?;
    lesson.rejects(&project)?;

    project.main()?.insert_after("case Hay { yield \"hay\"; }", &lesson.bray()?)?;

    project.main()?.insert_after("case Hay { yield 15; }", &lesson.bray()?)?;
    lesson.accepts(&project);

    project.main()?.insert_after("Carrots;", &lesson.bray()?)?;

    project
        .main()?
        .insert_after("case Carrots { yield \"carrots\"; }", &lesson.bray()?)?;

    project.main()?.insert_after("case Carrots { yield 20; }", &lesson.bray()?)?;

    project.main()?.append_to("func main", &lesson.bray()?)?;
    lesson.adds(&project)?;

    project.main()?.append_to("func main", &lesson.bray()?)?;
    project.main()?.append_to("func main", &lesson.bray()?)?;
    lesson.adds(&project)?;

    project.main()?.append(&lesson.bray()?);
    project.main()?.append_to("func main", &lesson.bray()?)?;
    lesson.adds(&project)?;

    lesson.shows(project.main()?)?;
    lesson.prints(&project)?;

    let mut exercises = project.clone();

    exercises.main()?.append_to("union Goods", &lesson.bray()?)?;
    exercises.main()?.append(&lesson.bray()?);
    exercises.main()?.append(&lesson.bray()?);

    exercises.main()?.append_to(
        "func main",
        "std.io.print_line(f\"{third.goods.is_food()} {distance(Weather.Rain(3))}\");",
    )?;

    lesson.answers(&exercises, "false 6");

    Ok(project)
}

pub(super) fn missing_values_and_errors(lesson: &mut Lesson, mut project: Project) -> Result<Project, String> {
    project.main()?.append_to("union Goods", &lesson.bray()?)?;

    let careless = lesson.bray()?;

    project.main()?.append_to("func main", &careless)?;
    lesson.rejects(&project)?;

    let careful = lesson.bray()?;

    project.main()?.replace_lines(&careless, &careful)?;
    lesson.adds(&project)?;

    project.main()?.add_after("func weight", &lesson.bray()?)?;
    project.main()?.append(&lesson.bray()?);
    project.main()?.replace_lines(&careful, &lesson.bray()?)?;
    lesson.adds(&project)?;

    project.main()?.insert_before("using std.io;", &lesson.bray()?)?;
    project.main()?.append(&lesson.bray()?);
    lesson.rejects(&project)?;

    project.main()?.add_before("func main", &lesson.bray()?)?;
    project.main()?.replace_declaration("func read_sacks", &lesson.bray()?)?;
    project.main()?.append(&lesson.bray()?);
    project.main()?.append(&lesson.bray()?);
    project.main()?.replace_declaration("func main", &lesson.bray()?)?;
    lesson.prints(&project)?;

    project.main()?.take("func describe")?;
    lesson.shows(project.main()?)?;
    lesson.prints(&project)?;

    let mut empty = project.clone();

    empty.main()?.insert_after("Incomplete;", "NoSacks;")?;
    empty.main()?.replace_declaration("func read_sacks", &lesson.bray()?)?;
    lesson.refuses(&empty, "error E7023");

    let answer = lesson.bray()?;
    let incomplete = "case Error(Incomplete) { std.io.print_line(f\"Something is missing in '{line}'\"); }";

    empty.main()?.insert_before(incomplete, &answer)?;
    empty.main()?.append_to("func main", "report(\"Ada, oats, -3\");")?;
    lesson.answers(&empty, "An order needs at least one sack");

    let mut weightless = project.clone();

    weightless
        .main()?
        .replace("func sack_weight() -> i32", "func sack_weight() -> i32?")?;

    weightless
        .main()?
        .replace("case Other(_) { yield 10; }", "case Other(_) { yield none; }")?;

    lesson.refuses(&weightless, "error E7001");
    weightless.main()?.replace_declaration("func weight", &lesson.bray()?)?;
    lesson.accepts(&weightless);

    let mut customer = project.clone();

    customer.main()?.append(&lesson.bray()?);
    lesson.accepts(&customer);

    Ok(project)
}
