//! Programs that don't work yet. Each one gets the errors that say what is wrong, and never stops the compiler.

use bray_diagnostics::{Diagnostic, DiagnosticKind, DiagnosticNoteKind};
use bray_testing::assert_goal_state_diagnostic_kind;

use super::support::fixtures::source_errors;
use crate::test_support::compilation;

const DECLARATIONS: &str = r"
    module app;

    struct Item { id: i32; }

    struct Sized<const N: usize> { value: i32; }

    union Color { Red; }

    trait Capacity
    {
        const VALUE: usize;
        const VALUES: [i32; VALUE] = [7; VALUE];
    }

    trait Shown { func show(); }

    const func capacity<T>() -> usize with(T: Capacity) { return T(Capacity).VALUE; }
";

/// Checks the kind of each error and the text that it points at. A syntax error has no text.
fn assert_errors(declarations: &str, expected: &[(DiagnosticKind, &str)]) {
    let source = format!("{DECLARATIONS}{declarations}");

    let expected = expected
        .iter()
        .map(|(kind, text)| (*kind, (*text).to_owned()))
        .collect::<Vec<_>>();

    assert_eq!(source_errors(&source), expected, "{declarations}");
}

#[test]
fn a_type_a_trait_or_a_module_is_not_a_value() {
    let wrong_kind = DiagnosticKind::BindingWrongNameKind;

    for (declarations, name) in [
        ("func f() -> i32 { return Item; }", "Item"),
        ("func f() { let value = Color; }", "Color"),
        ("func f() { let value = app.Item; }", "app.Item"),
        ("func f() { let value = app; }", "app"),
        ("func f() { let value = 1..Item; }", "Item"),
        ("func f() { let value = &Shown; }", "Shown"),
        ("func f<T>(pos value: T) { let other = (T, 1); }", "T"),
        ("func f(mut pos value: Item) { value = Item; }", "Item"),
        ("func f(pos value: i32) {} func g() { f(Item); }", "Item"),
        ("const N: i32 = Item + 1;", "Item"),
        ("static N: i32 = Item;", "Item"),
    ] {
        assert_errors(declarations, &[(wrong_kind, name)]);
    }

    assert_errors(
        r"
            func f() -> Color { return Color.Red; }

            func g() -> app.Item { return app.Item { id = 1 }; }

            func h<T>() -> usize with(T: Capacity) { return T(Capacity).VALUE; }
        ",
        &[],
    );

    assert_goal_state_diagnostic_kind(
        compilation("module app; struct Item {} func f() -> i32 { return Item; }").check_diagnostics(),
        DiagnosticKind::BindingWrongNameKind,
    );
}

#[test]
fn a_member_that_a_value_does_not_have_is_reported() {
    for (parameter, member) in [
        ("(i32, bool)", "value.2"),
        ("(i32, bool)", "value.99999999999999999999"),
        ("&(i32, bool)", "value.2"),
        ("Item", "value.0"),
        ("i32", "value.0"),
        ("T", "value.0"),
        ("func()", "value.0"),
    ] {
        assert_errors(
            &format!("func f<T>(pos value: {parameter}) {{ let member = {member}; }}"),
            &[(DiagnosticKind::CheckingNoApplicableCandidate, member)],
        );
    }

    for parameter in ["Item", "(i32, bool)"] {
        assert_errors(
            &format!("func f(pos value: {parameter}) {{ let member = value.name; }}"),
            &[(DiagnosticKind::BindingUnresolvedName, "value.name")],
        );
    }

    assert_errors("func f(pos value: (i32, bool)) -> bool { return value.1; }", &[]);

    assert_goal_state_diagnostic_kind(
        compilation("module app; func f(pos value: (i32, bool)) -> i32 { return value.2; }").check_diagnostics(),
        DiagnosticKind::CheckingNoApplicableCandidate,
    );
}

#[test]
fn a_constant_that_needs_broken_code_gets_only_the_error_of_that_code() {
    let unresolved = (DiagnosticKind::BindingUnresolvedName, "Missing");

    let missing_constant = (
        DiagnosticKind::CheckingMissingTraitFulfillment,
        "impl ItemCapacity = Item(Capacity) {}",
    );

    for (declarations, error) in [
        ("const N: Missing = 1;", unresolved),
        ("const N: Missing = [7; 3];", unresolved),
        ("const M: Missing = 1; const N: i32 = M + 1;", unresolved),
        ("static N: Missing = 1;", unresolved),
        ("const M: Missing = 1; static N: i32 = M + 1;", unresolved),
        (
            "const func count<const N: Missing>() -> usize { return 1; } static N: usize = count<3>();",
            unresolved,
        ),
        (
            "impl ItemCapacity = Item(Capacity) {} static N: usize = capacity<Item>();",
            missing_constant,
        ),
        (
            "const func count<const N: Missing>() -> usize { return 1; } const N: usize = count<3>();",
            unresolved,
        ),
        ("func f(pos value: i64) -> i32 { return value as Missing; }", unresolved),
        (
            "impl ItemCapacity = Item(Capacity) {} const N: usize = capacity<Item>();",
            missing_constant,
        ),
        (
            "impl ItemCapacity = Item(Capacity) {} func f() -> usize { return Item(Capacity).VALUES.length(); }",
            missing_constant,
        ),
        (
            "impl ItemCapacity = Item(Capacity) { const VALUE: i32 = 3; } const N: usize = capacity<Item>();",
            (DiagnosticKind::CheckingIncompatibleTraitFulfillment, "const VALUE: i32 = 3;"),
        ),
    ] {
        assert_errors(declarations, &[error]);
    }

    assert_errors(
        r"
            impl ItemCapacity = Item(Capacity) { const VALUE: usize = 3; }

            const N: [i32; 3] = Item(Capacity).VALUES;
        ",
        &[],
    );
}

#[test]
fn a_member_with_other_parameters_than_its_trait_is_reported() {
    let incompatible = DiagnosticKind::CheckingIncompatibleTraitFulfillment;

    let borrows_more = "func show(pos item: &Item) {}";

    assert_errors(
        &format!("impl ItemShown = Item(Shown) {{ {borrows_more} }}"),
        &[(incompatible, borrows_more)],
    );

    let compares_nothing = "const func equals() -> bool { return true; }";

    assert_errors(
        &format!(
            r"
                impl ItemEquatable = Item(Equatable<Item>) {{ {compares_nothing} }}

                const SAME: bool = Item {{ id = 1 }} == Item {{ id = 1 }};
            "
        ),
        &[(incompatible, compares_nothing)],
    );
}

#[test]
fn a_trait_that_nothing_declares_is_reported_in_a_with_clause() {
    assert_errors(
        "func f<T>() with(T: Missing) {}",
        &[(DiagnosticKind::BindingUnresolvedName, "Missing")],
    );
}

#[test]
fn an_array_generator_needs_a_source_that_it_can_iterate() {
    for (body, valid) in [("0", false), ("0..3", true)] {
        let generator = format!("each index in {body} {{ yield 1; }}");
        let source = format!("func f() -> [i32; 3] {{ return [{generator}]; }}");

        let error = (DiagnosticKind::CheckingUniterableSource, body);

        let expected: &[_] = if valid {
            &[]
        } else {
            &[error]
        };

        assert_errors(&source, expected);
    }
}

#[test]
fn an_implementation_for_an_unfinished_array_type_gets_a_syntax_error() {
    let source = format!("{DECLARATIONS}impl ItemsCapacity = [ [Item; N](Capacity) {{ const VALUE: usize = N; }}");

    assert_goal_state_diagnostic_kind(compilation(&source).check_diagnostics(), DiagnosticKind::SyntaxExpectedToken);
}

#[test]
fn a_program_with_a_missing_name_gets_a_syntax_error() {
    for declarations in [
        "const = 1;",
        "const N = 1;",
        "func f(with: i32) {}",
        "func f<T>() when(T:) {}",
        "impl ItemShown = Item(Shown) { func () {} }",
        "impl ItemCapacity = Item(Capacity) { const : usize = 1; }",
        "impl ItemCapacity = Item(Capacity) { const VALUE; } const N: usize = Item(Capacity).VALUE;",
        "impl ItemCapacity = Item(Capacity) { const VALUE: usize; } const N: usize = Item(Capacity).VALUE;",
        "trait Loud = Shown { func (); }",
        "trait Counted { predicate () = true; } impl ItemCounted = Item(Counted) { predicate () = true; }",
    ] {
        let source = format!("{DECLARATIONS}{declarations}");

        assert_goal_state_diagnostic_kind(
            compilation(&source).check_diagnostics(),
            DiagnosticKind::SyntaxExpectedToken,
        );
    }
}

#[test]
fn an_unknown_name_is_the_only_error_of_the_code_that_depends_on_it() {
    for (declarations, name) in [
        (
            "func f(pos value: &Missing) -> u8 { return match value { case Missing.One { yield 1; } }; }",
            "Missing",
        ),
        ("func f() { let make = lambda () -> [u8; MISSING] { return [7]; }; }", "MISSING"),
        (
            "struct Buffer<const N: Missing> { const VALUES: [i32; N] = [7; N]; }
             const ELEMENT: i32 = Buffer<3>.VALUES[2];",
            "Missing",
        ),
        (
            "impl Item(Capacity) { const VALUE: Missing = 2; }
             const FIRST: i32 = Item(Capacity).VALUES[0];",
            "Missing",
        ),
        (
            "trait Converts<T> { func convert() -> T; }
             impl ToNumber = Item(Converts<i32>) { func convert() -> i32 { return 1; } }
             impl ToTruth = Item(Missing<bool>) { func convert() -> bool { return true; } }
             overload Item(Converts) = { ToNumber, ToTruth, }",
            "Missing",
        ),
    ] {
        assert_errors(declarations, &[(DiagnosticKind::BindingUnresolvedName, name)]);
    }
}

#[test]
fn an_unfinished_type_or_implementation_is_the_only_error_of_the_code_that_uses_it() {
    for (declarations, kind, text) in [
        (
            "struct Guard { destruct() {} destruct() {} } func f(pos guard: Guard) {}",
            DiagnosticKind::DeclarationDuplicateLifecycleSlot,
            "destruct() {}",
        ),
        (
            "struct Node { next: Node; } func f(pos node: &Node) -> &Node { return &node.next; }",
            DiagnosticKind::CheckingRecursiveTypeRepresentation,
            "struct Node { next: Node; }",
        ),
        (
            "trait Measured { const func size() -> usize; }
             impl Item(Measured) {}
             const func measure<T>(pos value: &T) -> usize with(T: Measured) { return value.size(); }
             const SIZE: usize = measure(&Item { id = 1 });",
            DiagnosticKind::CheckingMissingTraitFulfillment,
            "impl Item(Measured) {}",
        ),
        (
            "impl Item(Shown) { func show<T>() {} }
             func f<T>(pos value: &T) with(T: Shown) { value.show(); }
             func g(pos item: &Item) { f(item); }",
            DiagnosticKind::CheckingIncompatibleTraitFulfillment,
            "func show<T>() {}",
        ),
    ] {
        assert_errors(declarations, &[(kind, text)]);
    }
}

#[test]
fn an_unfinished_link_directive_is_the_only_error_of_the_function_that_needs_it() {
    let source = r#"
        @link(name = "native)
        module app;

        @symbol(name = "read")
        @abi(c)
        extern trusted func read() -> i32
            uses(foreign_call);
    "#;

    let kinds = compilation(source)
        .check_diagnostics()
        .errors()
        .map(bray_diagnostics::Diagnostic::kind)
        .collect::<Vec<_>>();

    assert_eq!(
        kinds,
        [
            DiagnosticKind::LexicalUnterminatedStringLiteral,
            DiagnosticKind::SyntaxExpectedToken,
            DiagnosticKind::BindingMalformedDirectiveArgument,
        ]
    );
}

#[test]
fn a_trait_in_the_place_of_a_type_suggests_a_view() {
    for (declaration, suggests_view) in [
        ("func area(pos shape: &Shape) -> i32 { return 1; }", true),
        ("struct Holder { shape: box Shape; }", true),
        ("func area(pos shape: &LIMIT) -> i32 { return 1; }", false),
    ] {
        let application = compilation(&format!(
            "module app;\ntrait Shape {{ func area() -> i32; }}\nconst LIMIT: i32 = 1;\n{declaration}"
        ));

        let errors = application.check_diagnostics().errors().collect::<Vec<_>>();

        let [error] = errors.as_slice() else {
            panic!("{declaration}: {errors:?}");
        };

        assert_eq!(error.kind(), DiagnosticKind::BindingWrongNameKind, "{declaration}");

        assert_eq!(
            error
                .notes()
                .iter()
                .any(|note| note.kind() == DiagnosticNoteKind::WriteViewOfTrait),
            suggests_view,
            "{declaration}: {error:?}"
        );
    }
}

#[test]
fn a_local_name_that_a_module_has_suggests_another_name() {
    let compilation = compilation("module app; func f() -> i32 { let target = 1; return target; }");

    let notes = compilation
        .check_diagnostics()
        .iter()
        .filter(|diagnostic| diagnostic.kind() == DiagnosticKind::BindingNameAlreadyDefined)
        .flat_map(|diagnostic| diagnostic.notes())
        .map(|note| note.kind())
        .collect::<Vec<_>>();

    assert_eq!(notes, [DiagnosticNoteKind::NameBelongsOutsideFile]);
}

#[test]
fn a_module_can_use_a_name_of_the_language_by_its_full_path() {
    let declarations = "module app; struct Heap { id: i32; } func same() -> i32 { return 1; }";

    assert_eq!(
        source_errors(&format!(
            "{declarations} func f(pos heap: &app.Heap) -> i32 {{ return heap.id + app.same(); }}"
        )),
        []
    );

    for ambiguous in [
        "func f(pos heap: &Heap) {}",
        "func f() -> i32 { return same(); }",
    ] {
        let compilation = compilation(&format!("{declarations} {ambiguous}"));
        let diagnostics = compilation.check_diagnostics();

        assert_goal_state_diagnostic_kind(diagnostics, DiagnosticKind::BindingAmbiguousName);

        let notes = diagnostics.iter().map(Diagnostic::notes).collect::<Vec<_>>();

        assert!(
            matches!(notes[..], [[note]] if note.kind() == DiagnosticNoteKind::NameByFullPath),
            "{ambiguous}: {diagnostics:?}"
        );
    }
}

#[test]
fn a_name_inside_a_declaration_can_equal_a_name_of_the_language() {
    let errors = source_errors(
        "module app;
        struct Pair<Heap> { Range: Heap; }
        union Kind { Heap; Range; }
        func first(pos pair: &Pair<i32>) -> i32 { return pair.Range; }
        func kind() -> Kind { return Kind.Heap; }",
    );

    assert_eq!(errors, []);
}

#[test]
fn an_unknown_trait_in_a_constraint_gives_no_error_where_the_constraint_is_needed() {
    let declarations = "module app;
        trait Shown { func show() -> i32; }
        func needs<T>(pos value: &T) -> i32 with(T: Shown) { return value.show(); }
        func ends<T>(pos value: T) with(disposable<T>()) {}";

    for (user, other_errors) in [
        (
            "func user<T>(pos value: T) -> i32 with(T: Missing) { return needs(&value); }",
            &[][..],
        ),
        ("func user<T>(pos value: T) with(T: Missing) { ends(value); }", &[]),
        (
            "func user<T>(pos value: &T) -> i32 with(T: Missing) { return value.show(); }",
            &[],
        ),
        (
            "struct Holder<T> with(T: Missing) { value: T; }
             impl Holder<T> { func count() -> i32 { return needs(&self.value); } }",
            &[],
        ),
        (
            "func user<T>(pos value: T, pos flag: bool) -> i32 with(T: Missing) { return needs(&flag); }",
            &[DiagnosticKind::CheckingTypeLacksTrait],
        ),
    ] {
        let compilation = compilation(&format!("{declarations} {user}"));

        let kinds = compilation
            .check_diagnostics()
            .errors()
            .map(|diagnostic| diagnostic.kind())
            .collect::<Vec<_>>();

        assert_eq!(
            kinds,
            [&[DiagnosticKind::BindingUnresolvedName], other_errors].concat(),
            "{user}"
        );
    }
}

#[test]
fn a_constraint_with_an_error_is_the_only_error_of_the_code_that_needs_it() {
    let declarations = "module app;
        struct Queue<T> with(T: Comparable)
        {
            mut first: T?;

            construct() -> Self { return { first = none }; }

            func is_before(pos left: &T, pos right: &T) -> bool { return left.* < right.*; }
        }
        struct Job { rank: i32; }";

    let compilation = compilation(&format!(
        "{declarations} func user() {{ let queue = Queue<Job>(); _ = queue; }}"
    ));

    let kinds = compilation
        .check_diagnostics()
        .errors()
        .map(|diagnostic| diagnostic.kind())
        .collect::<Vec<_>>();

    assert_eq!(kinds, [DiagnosticKind::BindingGenericArgumentCountMismatch]);
}

#[test]
fn an_error_in_a_declaration_is_not_repeated_where_the_program_uses_it() {
    let declarations = "module app;
        struct Job { rank: i32; }
        func takes(pos value: Missing) -> i32 { return 1; }
        func gives(pos value: i32) -> Missing { return 1; }
        func needs(pos value: i32) -> i32 requires(value > missing) { return value; }
        func fills(pos value: i32, step: i32 = missing) -> i32 { return value; }
        func orders<T>(pos value: T) -> T with(T: Comparable) { return value; }
        overload run = { takes, only }
        func only(pos value: bool) -> bool { return value; }
        struct Counter
        {
            mut value: i32;

            mut func add(pos amount: Missing) -> i32 { return self.value; }

            func sum(pos other: i32) -> i32 requires(other > missing) { return self.value; }
        }";

    let declared = compilation(declarations).check_diagnostics().errors().count();

    for body in [
        "_ = takes({ rank = 1 });",
        "let count = takes(1); let next = count + 1; _ = next;",
        "let next: i32 = takes(Job { rank = 1 }) + 1; _ = next;",
        "let given = gives(1); _ = given;",
        "let count = needs(1); let next = count + 1; _ = next;",
        "let count = fills(1); let next = count + 1; _ = next;",
        "let job = orders(Job { rank = 1 }); let next = job.rank + 1; _ = next;",
        "let flag = run(true); if flag { return; }",
        "let mut counter = Counter { value = 1 }; let next = counter.add(1) + 1; _ = next;",
        "let counter = Counter { value = 1 }; let next = counter.sum(1) + 1; _ = next;",
    ] {
        let compilation = compilation(&format!("{declarations} func user() {{ {body} }}"));

        let kinds = compilation
            .check_diagnostics()
            .errors()
            .map(|diagnostic| diagnostic.kind())
            .collect::<Vec<_>>();

        assert_eq!(kinds.len(), declared, "{body}: {kinds:?}");
    }
}

#[test]
fn a_mistake_in_the_use_of_a_declaration_with_an_error_is_still_reported() {
    let declarations = "module app; func takes(pos value: Missing) -> i32 { return 1; }";

    for (body, kind) in [
        (
            "let text: string = takes(1); _ = text;",
            DiagnosticKind::CheckingIncompatibleExpressionType,
        ),
        ("_ = takes(1, 2);", DiagnosticKind::CheckingIncompatibleCandidate),
    ] {
        let compilation = compilation(&format!("{declarations} func user() {{ {body} }}"));

        let mut kinds = compilation
            .check_diagnostics()
            .errors()
            .map(|diagnostic| diagnostic.kind())
            .collect::<Vec<_>>();

        kinds.sort();

        assert_eq!(kinds, [DiagnosticKind::BindingUnresolvedName, kind], "{body}");
    }
}
