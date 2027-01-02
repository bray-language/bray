use super::super::lesson::Lesson;
use super::super::project::Project;

pub(super) fn owners(lesson: &mut Lesson, mut project: Project) -> Result<(), String> {
    project.main()?.set(lesson.bray()?);
    lesson.prints(&project)?;

    project.main()?.set(lesson.bray()?);
    lesson.prints(&project)?;

    let meal = project.clone();
    let mut twice = project.clone();

    twice.main()?.insert_after("eat(oats);", "eat(oats);")?;
    lesson.rejects(&twice)?;

    let mut moved = project.clone();

    moved.main()?.insert_paragraph_before("eat(oats);", &lesson.bray()?)?;

    lesson.refuses(&moved, "error E7035: 'oats' was already moved");

    let mut repeated = project.clone();

    repeated.main()?.replace_lines("eat(oats);", &lesson.bray()?)?;
    lesson.rejects(&repeated)?;

    project.main()?.replace_declaration("struct Sack", &lesson.bray()?)?;
    project.main()?.replace_declaration("func main", &lesson.bray()?)?;
    lesson.prints(&project)?;

    let ending = project.clone();

    project.main()?.take("destruct")?;
    project.main()?.add_before("func main", &lesson.bray()?)?;
    project.main()?.append_to("func main", &lesson.bray()?)?;
    lesson.adds(&project)?;
    lesson.remarks("apples");

    let unweighed = project.clone();

    project.main()?.append(&lesson.bray()?);
    project.main()?.append_to("func main", &lesson.bray()?)?;
    lesson.adds(&project)?;

    lesson.shows(project.main()?)?;
    lesson.prints(&project)?;

    let mut cart = unweighed;

    cart.main()?.append(&lesson.bray()?);
    cart.main()?.append_to("func main", &lesson.bray()?)?;
    lesson.answers(&cart, "Eating 5 kg of apples");
    cart.main()?.append_to("func main", "eat(apples);")?;
    lesson.refuses(&cart, "error E7035: 'apples' was already moved");

    let mut method = meal;

    method.main()?.append_to("struct Sack", &lesson.bray()?)?;
    method.main()?.replace("    eat(oats);", "    oats.eat();")?;
    method.main()?.take("func eat")?;
    lesson.answers(&method, "Eating 25 kg of oats");

    let mut uneaten = ending;

    uneaten.main()?.replace("    eat(oats);\n\n", "")?;
    lesson.adds(&uneaten)?;

    Ok(())
}

pub(super) fn borrowing(lesson: &mut Lesson, mut project: Project) -> Result<(), String> {
    project.main()?.set(lesson.bray()?);
    lesson.rejects(&project)?;

    project.main()?.replace_lines("weigh(oats);", &lesson.bray()?)?;
    lesson.prints(&project)?;

    project.main()?.append(&lesson.bray()?);
    lesson.rejects(&project)?;

    project.main()?.replace_declaration("func feed", &lesson.bray()?)?;
    project.main()?.replace_declaration("func main", &lesson.bray()?)?;
    lesson.prints(&project)?;

    project.main()?.append(&lesson.bray()?);
    project.main()?.append_to("func main", &lesson.bray()?)?;
    lesson.rejects(&project)?;

    project
        .main()?
        .replace_lines("feed(&mut oats, kilograms = 10);\nweigh(best);", &lesson.bray()?)?;

    lesson.adds(&project)?;

    project.main()?.append(&lesson.bray()?);
    lesson.rejects(&project)?;

    project.main()?.replace_declaration("func fresh_sack", &lesson.bray()?)?;
    project.main()?.append_to("func main", &lesson.bray()?)?;
    lesson.adds(&project)?;

    project.main()?.append(&lesson.bray()?);
    lesson.rejects(&project)?;

    project.main()?.replace_declaration("func count_up", &lesson.bray()?)?;
    project.main()?.append_to("func main", &lesson.bray()?)?;
    lesson.adds(&project)?;

    lesson.shows(project.main()?)?;
    lesson.prints(&project)?;

    let mut moved = project.clone();

    moved.main()?.append(&lesson.bray()?);
    moved.main()?.append_to("func main", &lesson.bray()?)?;
    moved.main()?.append_to("func main", "weigh(&oats);")?;
    lesson.answers(&moved, "The oats weigh 13 kg");
    moved.main()?.replace("from = &mut apples", "from = &mut oats")?;
    lesson.refuses(&moved, "error E7036: 'oats' can't be mutably borrowed");

    project.main()?.take("func feed")?;
    project.main()?.append_to("struct Sack", &lesson.bray()?)?;

    project
        .main()?
        .replace_lines("feed(&mut oats, kilograms = 5);", &lesson.bray()?)?;

    project
        .main()?
        .replace_lines("feed(&mut oats, kilograms = 10);", "oats.feed(kilograms = 10);")?;

    lesson.answers(&project, "The donkey has been here 2 times");

    Ok(())
}

pub(super) fn lists_and_maps(lesson: &mut Lesson, mut project: Project) -> Result<Project, String> {
    project.main()?.insert_after("using core.string;", &lesson.bray()?)?;
    project.main()?.take("func report")?;
    project.main()?.replace_declaration("func main", &lesson.bray()?)?;
    lesson.prints(&project)?;

    let outside = lesson.bray()?;

    project.main()?.append_to("func main", &outside)?;
    lesson.stops(&project)?;

    let careful = lesson.bray()?;

    project.main()?.replace_lines(&outside, &careful)?;
    lesson.adds(&project)?;

    project.main()?.replace_lines(&careful, &lesson.bray()?)?;
    lesson.rejects(&project)?;

    project.main()?.replace_lines("total += sacks;", &lesson.bray()?)?;
    lesson.adds(&project)?;

    let sawing = lesson.bray()?;

    project.main()?.append_to("func main", &sawing)?;
    lesson.rejects(&project)?;

    project.main()?.replace_lines(&sawing, &lesson.bray()?)?;
    lesson.adds(&project)?;

    project.main()?.append_to("func main", &lesson.bray()?)?;
    lesson.adds(&project)?;

    let mut sorted = project.clone();

    project.main()?.add_before("func main", &lesson.bray()?)?;
    project.main()?.replace_declaration("func main", &lesson.bray()?)?;

    project
        .main()?
        .replace_lines("func print_bill(pos delivery: Delivery)", &lesson.bray()?)?;

    lesson.prints(&project)?;

    project.main()?.append(&lesson.bray()?);
    project.main()?.append_to("func main", &lesson.bray()?)?;
    lesson.adds(&project)?;

    let mut array = project.clone();

    array.main()?.append_to("func main", &lesson.bray()?)?;
    array.main()?.append_to("func main", "std.io.print_line(carts[1]);")?;
    lesson.answers(&array, "12");

    lesson.shows(project.main()?)?;
    lesson.prints(&project)?;

    let mut largest = project.clone();

    largest.main()?.append(&lesson.bray()?);

    largest.main()?.append_to(
        "func main",
        "if let ?delivery = largest(&deliveries)\n{\n    std.io.print_line(delivery.customer);\n}",
    )?;

    lesson.answers(&largest, "Bo");

    let mut busy = project.clone();

    busy.main()?.append_to("func main", &lesson.bray()?)?;
    lesson.answers(&busy, "Bo");

    sorted.main()?.insert_after("orders.push(12);", "\norders.sort_stable();")?;

    lesson.answers(&sorted, "One more for everybody: 13");

    Ok(project)
}
