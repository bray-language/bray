//! Type members of traits in the headers of implementations and in other written types.

use bray_diagnostics::{DiagnosticKind, SeverityKind};

use crate::test_support::compilation;

const TYPES: &str = "module app;
    trait Source { type Item; }
    trait Shown { func show() -> i32; }
    trait Wrapped<V> { func show() -> i32; }
    struct Numbers {}
    struct Letters {}
    struct Plain {}
    struct Reader<T> { value: T; }
    struct Sized<T, const N: usize> { value: T; }
    impl Numbers(Source) { type Item = i32; }
    func shown<T>(pos value: &T) with(T: Shown) {}
    func wraps<T, V>(pos value: &T, pos item: &V) with(T: Wrapped<V>) {}";

const SHOW: &str = "{ func show() -> i32 { return 1; } }";

/// Returns the kind of each error in a module with [`TYPES`] and `declarations`, where `SHOW` is the body of an
/// implementation.
fn errors(declarations: &str) -> Vec<DiagnosticKind> {
    compilation(&format!("{TYPES}\n{}", declarations.replace("SHOW", SHOW)))
        .check_diagnostics()
        .iter()
        .filter(|diagnostic| diagnostic.severity() == SeverityKind::Error)
        .map(bray_diagnostics::Diagnostic::kind)
        .collect()
}

#[test]
fn a_type_member_in_the_trait_application_has_the_value_for_each_type() {
    let header = "impl Reader<T>(Wrapped<T(Source).Item>) with(T: Source) SHOW";

    for uses in [
        "",
        "func f(pos reader: &Reader<Numbers>) -> i32 { return reader.show(); }",
        "func f(pos reader: &Reader<Numbers>, pos item: &i32) { wraps(reader, item); }",
        "func f<T>(pos reader: &Reader<T>, pos item: &T(Source).Item) with(T: Source) { wraps(reader, item); }",
        "impl Reader<T>(Source) with(T: Source) { type Item = T(Source).Item; }
         func f(pos reader: &Reader<Reader<Numbers>>, pos item: &i32) { wraps(reader, item); }",
    ] {
        assert_eq!(errors(&format!("{header} {uses}")), [], "{uses}");
    }

    for uses in [
        "func f(pos reader: &Reader<Numbers>, pos item: &u8) { wraps(reader, item); }",
        "func f(pos reader: &Reader<Letters>, pos item: &i32) { wraps(reader, item); }",
    ] {
        assert_eq!(
            errors(&format!("{header} {uses}")),
            [DiagnosticKind::CheckingNoApplicableCandidate],
            "{uses}"
        );
    }
}

#[test]
fn a_closed_type_member_is_the_same_as_its_value() {
    for declarations in [
        "impl Plain(Wrapped<Numbers(Source).Item>) SHOW func f(pos value: &Plain, pos item: &i32) { wraps(value, item); }",
        "impl Reader<Numbers(Source).Item>(Shown) SHOW func f(pos value: &Reader<i32>) { shown(value); }",
        "impl Reader<Numbers(Source).Item>(Shown) SHOW func f(pos value: &Reader<i32>) -> i32 { return value.show(); }",
        "impl Reader<Numbers(Source).Item> SHOW func f(pos value: &Reader<i32>) -> i32 { return value.show(); }",
        "impl Plain(Wrapped<Plain(Source).Item>) SHOW impl Plain(Source) { type Item = u8; }
         func f(pos value: &Plain, pos item: &u8) { wraps(value, item); }",
    ] {
        assert_eq!(errors(declarations), [], "{declarations}");
    }

    for declarations in [
        "impl Plain(Wrapped<Numbers(Source).Item>) SHOW func f(pos value: &Plain, pos item: &u8) { wraps(value, item); }",
        "impl Reader<Numbers(Source).Item>(Shown) SHOW func f(pos value: &Reader<u8>) { shown(value); }",
    ] {
        assert_eq!(
            errors(declarations),
            [DiagnosticKind::CheckingNoApplicableCandidate],
            "{declarations}"
        );
    }
}

#[test]
fn a_parameter_can_come_from_a_part_after_the_type_member() {
    let declarations = "impl Reader<T(Source).Item>(Wrapped<T>) with(T: Source) SHOW
        func f(pos value: &Reader<i32>, pos source: &Numbers) { wraps(value, source); }";

    assert_eq!(errors(declarations), []);
}

#[test]
fn a_type_member_and_a_constant_can_wait_for_their_values_together() {
    let declarations = "impl Sized<T, 3 + 1>(Wrapped<T(Source).Item>) with(T: Source) SHOW
        func f(pos value: &Sized<Numbers, 4>, pos item: &i32) { wraps(value, item); }";

    assert_eq!(errors(declarations), []);
}

#[test]
fn implementations_with_type_members_overlap_where_their_types_can_be_equal() {
    let overlapping = [DiagnosticKind::CheckingOverlappingImplementation; 2];
    let ungrouped = [DiagnosticKind::CheckingUngroupedImplementationOverloads; 2];
    let closed = "impl A = Plain(Wrapped<Numbers(Source).Item>) SHOW";
    let open = "impl A = Reader<T>(Wrapped<T(Source).Item>) with(T: Source) SHOW";

    for (first, second, expected) in [
        (closed, "impl B = Plain(Wrapped<i32>) SHOW", &overlapping[..]),
        // Two implementations of a trait for one type with different arguments need an overload family.
        (closed, "impl B = Plain(Wrapped<u8>) SHOW", &ungrouped),
        (closed, "impl B = Reader<u8>(Wrapped<i32>) SHOW", &[]),
        (open, "impl B = Reader<Numbers>(Wrapped<i32>) SHOW", &overlapping),
        (open, "impl B = Plain(Wrapped<i32>) SHOW", &[]),
        (
            "impl A = Reader<Numbers(Source).Item>(Shown) SHOW",
            "impl B = Reader<i32>(Shown) SHOW",
            &overlapping,
        ),
        (
            "impl A = Reader<Numbers(Source).Item>(Shown) SHOW",
            "impl B = Reader<u8>(Shown) SHOW",
            &[],
        ),
        (
            "impl A = Reader<T(Source).Item>(Shown) with(T: Source) SHOW",
            "impl B = Reader<u8>(Shown) SHOW",
            &overlapping,
        ),
    ] {
        assert_eq!(errors(&format!("{first} {second}")), expected, "{first} {second}");
    }
}

#[test]
fn a_type_member_needs_a_type_that_implements_the_trait() {
    for declarations in [
        "impl Reader<Letters(Source).Item>(Shown) SHOW",
        "impl Reader<Letters(Source).Item> SHOW",
        "impl Plain(Wrapped<Letters(Source).Item>) SHOW",
        "impl Reader<T>(Wrapped<T(Source).Item>) SHOW",
        // Whether these apply depends on the member that they would give.
        "impl Reader<Reader<i32>(Source).Item>(Source) { type Item = i32; }",
        "impl Plain(Source) with(Reader<Plain(Source).Item>: Shown) { type Item = i32; }",
        "func f(pos item: &Letters(Source).Item) {}",
        "func f<T>(pos item: &T(Source).Item) {}",
        "func f<T>(pos item: &T) with(T(Source).Item == i32) {}",
        "func f() -> Letters(Source).Item { panic(\"none\"); }",
        "struct Pair { items: (Letters(Source).Item, i32); }",
        "impl Plain { type Id = Letters(Source).Item; }",
        "trait Lent = Wrapped<Letters(Source).Item> {}",
    ] {
        assert_eq!(
            errors(declarations),
            [DiagnosticKind::CheckingInapplicableMember],
            "{declarations}"
        );
    }

    bray_testing::assert_goal_state_diagnostic_kind(
        compilation(&format!("{TYPES} func f(pos item: &Letters(Source).Item) {{}}")).check_diagnostics(),
        DiagnosticKind::CheckingInapplicableMember,
    );
}

#[test]
fn a_type_member_can_rely_on_what_the_declaration_states() {
    for declarations in [
        "func f<T>(pos item: &T(Source).Item) with(T: Source) {}",
        "func f<T>(pos item: &T) with(T(Source).Item == i32, T: Source) {}",
        "struct Pair<T> with(T: Source) { item: T(Source).Item; }",
        "impl Reader<T> with(T: Source) { func item(pos item: &T(Source).Item) {} }",
        "trait Lender { type Lent; func lend() -> Lent; func whole(pos lent: &Self(Lender).Lent); }",
        "func f<T>(pos item: &(T(Source).Item)(Source).Item) with(T: Source, T(Source).Item: Source) {}",
    ] {
        assert_eq!(errors(declarations), [], "{declarations}");
    }
}

#[test]
fn a_refinement_gives_the_type_members_of_the_refined_trait() {
    let refinement = "trait Stream { type Item; mut func next() -> Item?; }
        trait Total = Stream { mut func next() -> Item? executes(total); }";

    for declarations in [
        "func f<T>(pos item: &T(Stream).Item) with(T: Total) {}",
        "func f<T>(pos item: &T) with(T: Total, T(Stream).Item == i32) {}",
        "impl Reader<T>(Wrapped<T(Stream).Item>) with(T: Total) SHOW",
    ] {
        assert_eq!(errors(&format!("{refinement} {declarations}")), [], "{declarations}");
    }
}

#[test]
fn an_implementation_fulfills_its_trait_with_the_type_that_the_member_stands_for() {
    let takes = "trait Takes<V> { func take(pos value: V) -> V; }";

    for (declarations, expected) in [
        (
            "impl Plain(Takes<Numbers(Source).Item>) { func take(pos value: i32) -> i32 { return value; } }
             func f(pos plain: &Plain) -> i32 { return plain.take(3); }",
            vec![],
        ),
        (
            "impl Reader<T>(Takes<T(Source).Item>) with(T: Source)
             { func take(pos value: T(Source).Item) -> T(Source).Item { return value; } }
             func f(pos reader: &Reader<Numbers>) -> i32 { return reader.take(3); }",
            vec![],
        ),
        (
            "impl Reader<Numbers(Source).Item>(Takes<Numbers(Source).Item>)
             { func take(pos value: i32) -> i32 { return self.value; } }
             func f(pos reader: &Reader<i32>) -> i32 { return reader.take(3); }",
            vec![],
        ),
        (
            "impl Plain(Takes<Numbers(Source).Item>) { func take(pos value: u8) -> u8 { return value; } }",
            vec![DiagnosticKind::CheckingIncompatibleTraitFulfillment],
        ),
    ] {
        assert_eq!(errors(&format!("{takes} {declarations}")), expected, "{declarations}");
    }
}

/// Two types that implement a trait only for some arguments, and functions that use the trait.
const CONDITIONAL: &str = "trait Store with(Item: Copyable) { type Item; func get() -> Item; }
    struct Small<T> { value: T; }
    struct Holder<S> with(S: Store, S(Store).Item: Copyable) { store: S; }
    impl Small<T>(Store) with(T: Copyable, disposable<T>()) { type Item = T; func get() -> T { return self.value; } }
    func inner<S>(pos store: &S) -> S(Store).Item with(S: Store, S(Store).Item: Copyable) { return store.get(); }";

#[test]
fn a_member_of_a_conditional_implementation_is_known_where_its_conditions_hold() {
    for (signature, body) in [
        ("func f<T>(pos small: &Small<T>) -> T", "{ return inner(small); }"),
        (
            "func f<T>(pos small: &Small<T>) -> Small<T>(Store).Item",
            "{ return small.value; }",
        ),
        (
            "func f<T>(pos small: Small<T>) -> Holder<Small<T>>",
            "{ return { store = small }; }",
        ),
        (
            "impl Holder<Small<T>>(Store)",
            "{ type Item = Small<T>(Store).Item; func get() -> T { return self.store.get(); } }",
        ),
    ] {
        for (conditions, holds) in [
            ("T: Copyable, disposable<T>()", true),
            ("T: Copyable", true),
            ("disposable<T>()", false),
        ] {
            let found = errors(&format!("{CONDITIONAL} {signature} with({conditions}) {body}"));

            assert_eq!(found.is_empty(), holds, "{signature} with({conditions}): {found:?}");
        }
    }
}

#[test]
fn a_type_made_from_copyable_types_meets_the_conditions_of_an_implementation() {
    for (part, holds) in [
        ("(T, i32)", true),
        ("T?", true),
        ("[T; 2]", true),
        ("(T, Plain)", false),
    ] {
        for body in ["small.get()", "inner(small)"] {
            let found = errors(&format!(
                "{CONDITIONAL} func f<T>(pos small: &Small<{part}>) -> {part} with(T: Copyable) {{ return {body}; }}"
            ));

            assert_eq!(found.is_empty(), holds, "{part} {body}: {found:?}");
        }
    }
}
