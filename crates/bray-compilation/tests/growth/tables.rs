use crate::{assert_grows_with_the_program, repeated};

/// Returns a module with a table of rows.
fn table(declarations: &str, row: &str, count: usize, rows: impl Fn(usize) -> String) -> String {
    let rows = repeated(count, |index| format!("    {},", rows(index)));

    format!("module app;\n\n{declarations}\n\nstatic TABLE: [{row}; {count}] = [\n{rows}\n];\n\nfunc main() {{}}\n")
}

#[test]
fn texts() {
    assert_grows_with_the_program(1000, |size| table("", "string", size, |index| format!("\"text {index}\"")));
}

#[test]
fn structs() {
    assert_grows_with_the_program(1000, |size| {
        table("struct Row { a: u32; b: u32; }", "Row", size, |index| {
            format!("Row {{ a = {index}, b = {index} }}")
        })
    });
}

#[test]
fn fields_of_one_struct() {
    assert_grows_with_the_program(1000, |size| {
        let fields = repeated(size, |index| format!("    f{index}: u32;"));

        let values = (0..size)
            .map(|index| format!("f{index} = {index}"))
            .collect::<Vec<_>>()
            .join(", ");

        format!(
            "module app;\n\nstruct Wide\n{{\n{fields}\n}}\n\nfunc make() -> Wide {{ return {{ {values} }}; }}\n\nfunc main() {{}}\n"
        )
    });
}

#[test]
fn entries_that_a_constant_function_computes() {
    assert_grows_with_the_program(4000, |size| {
        format!(
            "module app;

const SIZE: usize = {size};

const func mixed(pos value: usize) -> usize {{ return value ^ (value >> 3); }}

const func filled() -> [usize; SIZE]
{{
    let mut table: [usize; SIZE] = [0; SIZE];

    for index in 0..SIZE {{ table[index] = mixed(index); }}

    return table;
}}

static TABLE: [usize; SIZE] = filled();

func main() {{}}
"
        )
    });
}
