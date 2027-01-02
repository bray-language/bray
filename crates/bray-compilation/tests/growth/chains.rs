use crate::assert_grows_with_the_program;

const NODE: &str = "
struct Node
{
    value: u32;

    func next() -> Node { return Node { value = self.value ^ 1 }; }

    func pair() -> [Node; 2] { return [Node { value = 1 }, Node { value = self.value }]; }

    func with_value<T>(pos other: T) -> Node with(T: Copyable) { return Node { value = self.value }; }
}
";

/// Returns a program with one expression, which repeats `link`.
fn chain(declarations: &str, start: &str, link: &str, end: &str, size: usize) -> String {
    let links = format!("\n        {link}").repeat(size);

    format!(
        "module app;\n{declarations}\nfunc run(pos n: u32) -> u32\n{{\n    return {start}{links}{end};\n}}\n\nfunc main() {{}}\n"
    )
}

#[test]
fn operators() {
    assert_grows_with_the_program(250, |size| chain("", "n", "^ 1", "", size));
}

#[test]
fn operators_between_calls() {
    // At first only the result of the function says what the operators give, and it reaches them from the outside.
    assert_grows_with_the_program(100, |size| {
        chain("func id(pos n: u32) -> u32 { return n; }", "id(n)", "^ id(1)", "", size)
    });
}

#[test]
fn conditions() {
    assert_grows_with_the_program(250, |size| {
        chain("", "if n == 0", "|| n == 1", "\n    { yield 1; } else { yield 2; }", size)
    });
}

#[test]
fn alternatives() {
    assert_grows_with_the_program(250, |size| {
        chain(
            "",
            "if n == 0 { yield 0; }",
            "else if n == 1 { yield 1; }",
            " else { yield 2; }",
            size,
        )
    });
}

#[test]
fn method_calls() {
    assert_grows_with_the_program(250, |size| chain(NODE, "Node { value = n }", ".next()", ".value", size));
}

#[test]
fn indexed_method_calls() {
    assert_grows_with_the_program(50, |size| chain(NODE, "Node { value = n }", ".pair()[0]", ".value", size));
}

#[test]
fn generic_method_calls() {
    assert_grows_with_the_program(50, |size| chain(NODE, "Node { value = n }", ".with_value(n)", ".value", size));
}
