use crate::test_support::{
    assert_expression_representation, compilation, only_call_selection, source_callable_body_key,
    source_function_body_key,
};
use bray_bound_tree::{SelectedArgument, SemanticSelection};
use bray_compiler_known::RepresentationRole;
use bray_diagnostics::{
    DiagnosticArg, DiagnosticArgName, DiagnosticArgValue, DiagnosticKind, DiagnosticRelatedLocationKind,
    DiagnosticSelectionCandidateIdentity, DiagnosticSelectionCandidateSignature, DiagnosticType,
};
use bray_testing::assert_goal_state_diagnostic_kind;

use super::support::fixtures::source_errors;

#[test]
fn overload_narrowing_provides_context_before_literal_defaults() {
    let compilation = compilation(concat!(
        "module app;\n",
        "func main()\n",
        "{\n",
        "    let result = choose(true, 1);\n",
        "}\n",
        "func choose_wide(pos key: bool, pos value: i64) -> i64\n",
        "{\n",
        "    return value;\n",
        "}\n",
        "func choose_default(pos key: i32, pos value: i32) -> i32\n",
        "{\n",
        "    return value;\n",
        "}\n",
        "overload choose = {choose_wide, choose_default}\n",
    ));

    let key = source_callable_body_key(&compilation);

    let types = match compilation.expression_types(key.clone()) {
        Ok(types) => types,
        Err(error) => panic!("expression types must publish: {error:?}"),
    };

    let selections = match compilation.semantic_selections(key) {
        Ok(selections) => selections,
        Err(error) => panic!("semantic selections must publish: {error:?}"),
    };

    assert!(
        types.diagnostics().is_empty(),
        "overload typing must be diagnostic-free: {:?}",
        types.diagnostics()
    );

    assert!(
        selections.diagnostics().is_empty(),
        "overload selection must be diagnostic-free: {:?}",
        selections.diagnostics()
    );

    let selection = only_call_selection(selections.value());

    let SemanticSelection::Call(call) = selection.selection() else {
        panic!("overload call must publish a callable selection");
    };

    let [_, SelectedArgument::Explicit { expression, .. }] = call.arguments() else {
        panic!("overload call must retain both explicit arguments");
    };

    assert_expression_representation(&compilation, types.value(), *expression, RepresentationRole::ScalarI64);
}

#[test]
fn type_owned_overloads_resolve_named_constructors_and_methods() {
    let compilation = compilation(concat!(
        "module app;\n",
        "struct Buffer\n",
        "{\n",
        "    value: i32;\n",
        "    internal construct empty() -> Self\n",
        "    {\n",
        "        return {value = 0};\n",
        "    }\n",
        "    internal construct with_value(pos value: i32) -> Self\n",
        "    {\n",
        "        return {value = value};\n",
        "    }\n",
        "    overload new = {empty, with_value}\n",
        "    internal func read_bool(pos marker: bool) -> i32\n",
        "    {\n",
        "        return self.value;\n",
        "    }\n",
        "    internal func read_i32(pos marker: i32) -> i32\n",
        "    {\n",
        "        return self.value + marker;\n",
        "    }\n",
        "    overload read = {read_bool, read_i32}\n",
        "}\n",
        "func main()\n",
        "{\n",
        "    let shared: Buffer = Buffer.new();\n",
        "    let _: i32 = shared.read(true);\n",
        "    let buffer: Buffer = Buffer.new(42);\n",
        "    let _: i32 = buffer.read(1);\n",
        "}\n",
    ));

    let key = source_function_body_key(&compilation, "main");

    let selections = compilation
        .semantic_selections(key)
        .unwrap_or_else(|error| panic!("type-owned overload selection must publish: {error:?}"));

    assert!(
        selections.diagnostics().is_empty(),
        "type-owned overloads must be diagnostic-free: {:?}",
        selections.diagnostics()
    );
}

#[test]
fn an_overloaded_method_selects_an_arm_that_exists_for_the_receiver() {
    let source = r#"
        module app;

        struct Cell<const N: u32>
        {
            value: u32;

            func plus(pos count: u32) -> u32 { return self.value; }
            func negated(pos flag: bool) -> bool { return !flag; }
            overload read = {plus, negated}
        }

        impl Cell<7>
        {
            func small(pos value: u32) -> u32 { return value; }
            func flag(pos value: bool) -> bool { return value; }
            overload size = {small, flag}
        }

        func used() -> u32
        {
            let cell: Cell<7> = {value = 1};

            if cell.read(true) || cell.size(false) { return cell.size(3); }

            let through = &cell;

            return through.read(1);
        }

        func other(pos cell: &Cell<8>) -> u32 { return cell.size(3); }

        func wrong_argument(pos cell: &Cell<7>) -> u32 { return cell.read("text"); }

        func without_call(pos cell: &Cell<7>)
        {
            let read = cell.read;
        }
    "#;

    assert_eq!(
        source_errors(source),
        [
            (DiagnosticKind::CheckingInapplicableMember, "cell.size".to_owned()),
            (DiagnosticKind::CheckingIncompatibleCandidate, "cell.read(\"text\")".to_owned()),
            (DiagnosticKind::CheckingCallRequired, "cell.read".to_owned()),
        ],
    );
}

#[test]
fn a_number_literal_matches_the_arms_whose_parameter_can_hold_it() {
    let source = r#"
        module app;

        func small(pos value: u32) -> u32 { return value; }
        func flag(pos value: bool) -> u32 { return 1; }
        func fraction(pos value: r32) -> u32 { return 2; }
        overload pick = {small, flag, fraction}

        func maybe(pos value: u32?) -> u32 { return 1; }
        func text(pos value: string) -> u32 { return 2; }
        overload optional = {maybe, text}

        func narrow(pos value: i32) -> u32 { return 1; }
        func wide(pos value: u64) -> u32 { return 1; }
        overload either = {narrow, wide}

        func used() -> u32
        {
            optional(3);
            pick(2.5);
            pick(1 + 2);

            return pick(3);
        }

        func ambiguous() { either(4); }

        func rejected() { optional(true); }
    "#;

    assert_eq!(
        source_errors(source),
        [
            (DiagnosticKind::CheckingAmbiguousCandidate, "either(4)".to_owned()),
            (DiagnosticKind::CheckingIncompatibleCandidate, "optional(true)".to_owned()),
        ],
    );
}

#[test]
fn equally_applicable_source_overloads_report_every_candidate() {
    let compilation = compilation(concat!(
        "module app;\n",
        "func main()\n",
        "{\n",
        "    let result = choose(1);\n",
        "}\n",
        "func first(pos value: i32) -> i32\n",
        "{\n",
        "    return value;\n",
        "}\n",
        "func second(pos value: i32) -> i32\n",
        "{\n",
        "    return value;\n",
        "}\n",
        "overload choose = {first, second}\n",
    ));

    let selections = compilation
        .semantic_selections(source_function_body_key(&compilation, "main"))
        .unwrap_or_else(|error| panic!("ambiguous selection must recover: {error:?}"));

    let diagnostics = selections.diagnostics();
    let mut ambiguous = diagnostics.by_kind(DiagnosticKind::CheckingAmbiguousCandidate);

    let Some(diagnostic) = ambiguous.next() else {
        panic!("one ambiguous selection expected: {diagnostics:?}");
    };

    assert!(ambiguous.next().is_none(), "{diagnostics:?}");

    let Some(DiagnosticArgValue::SelectionCandidates(candidates)) = diagnostic
        .args()
        .iter()
        .find(|argument| argument.name() == DiagnosticArgName::SelectionCandidates)
        .map(DiagnosticArg::value)
    else {
        panic!("ambiguous selection must retain its candidates: {diagnostic:?}");
    };

    assert_eq!(candidates.omitted_count(), 0);
    assert_eq!(candidates.candidates().len(), 2);

    let names = candidates
        .candidates()
        .iter()
        .map(|candidate| match candidate.identity() {
            DiagnosticSelectionCandidateIdentity::NamedDeclaration { name, .. } => name.as_str(),
            other => panic!("source function candidate must retain its name: {other:?}"),
        })
        .collect::<Vec<_>>();

    assert_eq!(names, ["first", "second"]);

    for candidate in candidates.candidates() {
        assert_eq!(
            candidate.signature(),
            &DiagnosticSelectionCandidateSignature::Callable {
                parameter_types: Box::new([DiagnosticType::I32]),
                result_type: DiagnosticType::I32,
            }
        );
    }

    assert_eq!(diagnostic.related_locations().len(), 2);

    assert!(
        diagnostic
            .related_locations()
            .iter()
            .all(|location| { location.kind() == DiagnosticRelatedLocationKind::SelectionCandidate })
    );

    assert!(
        diagnostic
            .related_locations()
            .windows(2)
            .all(|pair| pair[0].span() < pair[1].span())
    );

    assert_goal_state_diagnostic_kind(diagnostics, DiagnosticKind::CheckingAmbiguousCandidate);
}

#[test]
fn named_arguments_share_selection_mapping_with_type_inference() {
    let compilation = compilation(concat!(
        "module app;\n",
        "func main()\n",
        "{\n",
        "    let result = select(second = 1, first = true);\n",
        "}\n",
        "func select(pos first: bool, pos second: i64) -> i64\n",
        "{\n",
        "    return second;\n",
        "}\n",
    ));

    let key = source_callable_body_key(&compilation);

    let types = match compilation.expression_types(key.clone()) {
        Ok(types) => types,
        Err(error) => panic!("named-argument expression types must publish: {error:?}"),
    };

    let selections = match compilation.semantic_selections(key) {
        Ok(selections) => selections,
        Err(error) => panic!("named-argument selection must publish: {error:?}"),
    };

    let selection = only_call_selection(selections.value());

    let SemanticSelection::Call(call) = selection.selection() else {
        panic!("named call must publish a callable selection");
    };

    let [
        SelectedArgument::Explicit { expression: second, ordinal: 1, .. },
        SelectedArgument::Explicit { ordinal: 0, .. },
    ] = call.arguments()
    else {
        panic!("named call must preserve source order and declaration ordinals");
    };

    assert_expression_representation(&compilation, types.value(), *second, RepresentationRole::ScalarI64);
}

#[test]
fn dependent_pattern_bindings_wait_for_numeric_context_before_defaulting() {
    let compilation = compilation(
        r#"
        module app;
        func pair(pos value: u32) -> (u32, bool) { return (value, true); }
        func probe() -> u32 {
            let seed: u32 = 7;
            let low = seed & 65535;
            let high = seed >> 16;
            let next = high & 4294901760 | low + 1 & 65535;
            let (value, available) = pair(next);
            if available { return value; }
            return 0;
        }
    "#,
    );

    let diagnostics = compilation.check_diagnostics();

    assert!(!diagnostics.has_errors(), "{diagnostics:?}");

    let key = source_function_body_key(&compilation, "probe");

    let lowered = compilation.lowered_unit(key).expect("fixture callable must lower successfully");

    assert!(!lowered.diagnostics().has_errors(), "{:?}", lowered.diagnostics());
}

#[test]
fn an_absent_value_matches_only_the_arms_with_a_nullable_parameter() {
    let source = |first: &str, second: &str, call: &str| {
        format!(
            "
            module app;

            func first(pos value: {first}) {{}}
            func second(pos value: {second}) {{}}
            overload show = {{ first, second }}

            func example(pos is_known: bool, pos known: i32)
            {{
                {call}
            }}
            "
        )
    };

    for call in [
        "show(none);",
        "show({ yield none; });",
        "show(if is_known { yield known; } else { yield none; });",
    ] {
        let compilation = compilation(&source("i32?", "string", call));

        assert!(
            !compilation.check_diagnostics().has_errors(),
            "{call}: {:?}",
            compilation.check_diagnostics()
        );
    }

    for (first, second, kind) in [
        ("i32?", "r64?", DiagnosticKind::CheckingAmbiguousCandidate),
        ("string", "bool", DiagnosticKind::CheckingIncompatibleCandidate),
    ] {
        let errors = source_errors(&source(first, second, "show(none);"));

        assert_eq!(
            errors.iter().map(|(kind, _)| *kind).collect::<Vec<_>>(),
            [kind],
            "{first}, {second}"
        );
    }
}

/// Overloads whose arms have const parameters of different types.
const CONSTANT_ARMS: &str = "
    module app;

    overload pick = { small, large, text }

    const func small<const N: u8>(pos value: i32) -> usize { return if N == 3 { yield 30; } else { yield 1; }; }
    const func large<const N: usize>(pos value: bool) -> usize { return N; }
    const func text<const N: [u8; 2]>(pos value: char) -> usize { return 3; }

    overload inferred = { inferred_one, inferred_two }

    const func inferred_one<const N: [u8; 2], T>(pos value: &T) -> usize { return 1; }
    const func inferred_two<const N: [u8; 3], T>(pos value: &T, pos other: &T) -> usize { return 2; }

    const func half(pos value: usize) -> usize { return value / 2; }
    const func open<const N: usize>() -> usize { return pick<half(N)>(true); }

    const func large_from_code<const N: usize>() -> usize { return pick<CODE>(true); }
    const func small_from_code<const N: usize>() -> usize { return pick<CODE>(2); }
";

/// Code whose value is 3 for an odd `N`, for every integer type.
const CODE: &str = "
    if N > 0
    {
        let mut is_odd = false;
        for index in 0..N { is_odd = !is_odd; }
        yield if is_odd { yield 3; } else { yield 5; };
    }
    else { yield 4; }";

#[test]
fn an_argument_is_checked_against_the_const_parameter_of_each_arm() {
    for (value, expected) in [
        ("pick<5>(2)", 1),
        ("pick<5>(true)", 5),
        ("pick<300>(true)", 300),
        ("pick<[1, 2]>('a')", 3),
        ("inferred<[1, 2, 3]>(&1, &2)", 2),
        ("large_from_code<3>()", 3),
        ("large_from_code<4>()", 5),
        ("small_from_code<3>()", 30),
        ("small_from_code<4>()", 1),
        ("open<8>()", 4),
    ] {
        let source = format!("{CONSTANT_ARMS} func check() {{ let bytes: [u8; {value}] = [0; {expected}]; }}")
            .replace("CODE", CODE);

        assert_eq!(source_errors(&source), [], "{value}");
    }
}

#[test]
fn an_argument_that_fits_no_arm_is_reported() {
    for (call, expected) in [
        (
            "pick<missing>(true)",
            vec![(DiagnosticKind::BindingUnresolvedName, "missing".to_owned())],
        ),
        (
            "pick<true>(true)",
            vec![(DiagnosticKind::CheckingIncompatibleExpressionType, "true".to_owned()); 3],
        ),
    ] {
        assert_eq!(
            source_errors(&format!("{CONSTANT_ARMS} func check() {{ {call}; }}").replace("CODE", CODE)),
            expected,
            "{call}"
        );
    }

    // The argument fits one arm, but the value doesn't.
    let errors = source_errors(&format!("{CONSTANT_ARMS} func check() {{ pick<300>(2); }}").replace("CODE", CODE));

    assert!(
        errors.iter().all(|(_, place)| place != "300") && !errors.is_empty(),
        "{errors:?}"
    );
}

#[test]
fn arms_with_the_same_parameters_differ_by_their_static_constraints() {
    const ARMS: &str = "module app; \
        struct Pack<T, const N: usize> { internal elements: [T; N]; } \
        const func one<T>(pos value: &T) -> usize with(integer<T>()) { return 1; } \
        const func many<T, const N: usize>(pos value: &Pack<T, N>) -> usize with(integer<T>()) { return N; } \
        const func every<T>(pos value: &T) -> usize { return 0; } \
        const func only_shared<T>(pos value: &T) -> usize with(transferable<T>()) { return 0; }";

    let errors = |arms: &str| {
        source_errors(&format!(
            "{ARMS} overload count = {{ {arms} }} \
             func check(pos pack: Pack<u8, 4>) {{ let first: usize = count(&5); let second: usize = count(&pack); }}"
        ))
    };

    // A structure is never an integer.
    assert_eq!(errors("one, many"), []);

    // Some structures are transferable, and nothing separates the arm for every type.
    for arms in ["only_shared, many", "every, many"] {
        assert_eq!(
            errors(arms)
                .iter()
                .filter(|(kind, _)| *kind == DiagnosticKind::CheckingConflictingCallableOverloadSignature)
                .count(),
            2,
            "{arms}"
        );
    }
}

#[test]
fn an_arm_with_a_trait_constraint_conflicts_with_an_arm_for_a_type_that_has_the_trait() {
    for (item, subject, other, conflicts) in [
        ("&i32", "Flags", "&i32", true),
        ("&i32", "Plain", "&i32", false),
        // The member of an open type can be any type.
        ("&T(Source).Item", "Flags", "&bool", true),
        ("&T(Source).Item", "Flags", "&[Plain; 2]", true),
        ("&T(Source).Item", "Plain", "&bool", false),
    ] {
        let source = format!(
            "module app;
            trait Source {{ type Item; }}
            struct Flags {{ value: i32; }}
            struct Plain {{ value: i32; }}
            impl Flags(Source) {{ type Item = bool; }}
            func put_item<T>(pos source: &T, pos item: {item}) with(T: Source) {{}}
            func put_flag(pos source: &{subject}, pos item: {other}) {{}}
            overload put = {{ put_item, put_flag }}"
        );

        let conflict = |arm: &str| (DiagnosticKind::CheckingConflictingCallableOverloadSignature, arm.to_owned());

        let expected = if conflicts {
            vec![conflict("put_item"), conflict("put_flag")]
        } else {
            Vec::new()
        };

        assert_eq!(source_errors(&source), expected, "{source}");
    }
}

#[test]
fn an_arm_conflicts_when_a_parameter_can_equal_an_expression_of_itself() {
    let conflict = |arm: &str| (DiagnosticKind::CheckingConflictingCallableOverloadSignature, arm.to_owned());

    for (declarations, first, second) in [
        // `Wrap<i32>` has itself as the first parameter and `Wrap` of its member as the second one.
        (
            "trait Source { type Item; }
         struct Wrap<T> { value: T; }
         impl WrapSource = Wrap<T>(Source) { type Item = T; }",
            "<T>(pos left: &T, pos right: &T)",
            "<T>(pos left: &T, pos right: &Wrap<T(Source).Item>) with(T: Source)",
        ),
        // Zero is half of itself.
        (
            "struct Two<const A: usize, const B: usize> { value: u8; }",
            "<const N: usize>(pos value: &Two<N, N>)",
            "<const N: usize>(pos value: &Two<N, N / 2>)",
        ),
    ] {
        let source = format!(
            "module app; {declarations} func first{first} {{}} func second{second} {{}}
            overload both = {{ first, second }}"
        );

        assert_eq!(source_errors(&source), [conflict("first"), conflict("second")], "{source}");
    }

    // No type has a structure around itself as its value.
    let apart = "module app; struct Wrap<T> { value: T; }
        func first<T>(pos left: &T, pos right: &T) {}
        func second<T>(pos left: &T, pos right: &Wrap<T>) {}
        overload both = { first, second }";

    assert_eq!(source_errors(apart), []);
}

#[test]
fn arms_compare_parameters_that_stand_for_each_other() {
    let errors = |first: &str, second: &str| {
        source_errors(&format!(
            "module app; struct Wrap<T> {{ value: T; }} struct Two<const A: usize, const B: usize> {{ value: u8; }}
            func first{first} {{}} func second{second} {{}}
            overload both = {{ first, second }}"
        ))
    };

    // `A` is `Wrap<B>` and `B` is `Wrap<A>`, which no types are.
    for (first, second) in [
        ("<A>(pos a: &A, pos b: &Wrap<A>)", "<B>(pos a: &Wrap<B>, pos b: &B)"),
        (
            "<A>(pos a: &A, pos b: &Wrap<A>, pos c: &A)",
            "<B>(pos a: &Wrap<B>, pos b: &B, pos c: &B)",
        ),
    ] {
        assert_eq!(errors(first, second), [], "{first} {second}");
    }

    let conflicts =
        ["first", "second"].map(|arm| (DiagnosticKind::CheckingConflictingCallableOverloadSignature, arm.to_owned()));

    // All parameters are the same one.
    for (first, second) in [
        (
            "<A, D>(pos a: &A, pos b: &A, pos c: &D, pos d: &D, pos e: &D)",
            "<B, C>(pos a: &B, pos b: &C, pos c: &C, pos d: &B, pos e: &Wrap<i32>)",
        ),
        (
            "<const A: usize, const D: usize>(pos a: &Two<A, A>, pos b: &Two<D, D>, pos c: &Two<D, D>)",
            "<const B: usize, const C: usize>(pos a: &Two<B, C>, pos b: &Two<C, B>, pos c: &Two<5, 5>)",
        ),
    ] {
        assert_eq!(errors(first, second), conflicts, "{first} {second}");
    }

    assert_eq!(
        errors(
            "<const A: usize, const D: usize>(pos a: &Two<A, A>, pos b: &Two<D, D>, pos c: &Two<D, D>)",
            "<const B: usize, const C: usize>(pos a: &Two<B, C>, pos b: &Two<C, B>, pos c: &Two<5, 6>)",
        ),
        []
    );
}

#[test]
fn arms_check_constraints_with_every_known_parameter() {
    let errors = |declarations: &str| {
        source_errors(&format!(
            "module app; struct Wrap<T> {{ value: T; }} struct Sized<T, const N: usize> {{ value: T; }}
            struct Pair<T, U> {{ left: T; right: U; }} trait Marked {{}} impl Wrap<u8>(Marked) {{}}
            trait Shown {{}} trait Source {{ type Item; }} struct Numbers {{ value: i32; }}
            impl Numbers(Source) {{ type Item = Wrap<u8>; }} {declarations}"
        ))
        .into_iter()
        .map(|(kind, _)| kind)
        .collect::<Vec<_>>()
    };

    let arms = |first: &str, second: &str| {
        errors(&format!(
            "func first{first} {{}} func second{second} {{}} overload both = {{ first, second }}"
        ))
    };

    let conflicts = [DiagnosticKind::CheckingConflictingCallableOverloadSignature; 2];

    for (first, second, expected) in [
        // `A` is `Wrap<i32>`, whose parameter only the second argument decides.
        (
            "<A>(pos a: &A, pos b: &i32) with(A: Marked)",
            "<B>(pos a: &Wrap<B>, pos b: &B)",
            &[][..],
        ),
        (
            "<A>(pos a: &A, pos b: &u8) with(A: Marked)",
            "<B>(pos a: &Wrap<B>, pos b: &B)",
            &conflicts,
        ),
        (
            "<A>(pos a: &A, pos b: &[u8; 3]) with(A: Marked)",
            "<const N: usize>(pos a: &Sized<u8, N>, pos b: &[u8; N])",
            &[],
        ),
        (
            "<A>(pos a: &A, pos b: &Wrap<i32>, pos c: &i32) with(A: Marked)",
            "<B, C>(pos a: &Wrap<B>, pos b: &B, pos c: &C)",
            &[],
        ),
        // The type of `Item` is known only when the source is.
        (
            "<A>(pos a: &A, pos b: &Numbers) with(A: Marked)",
            "<B>(pos a: &B(Source).Item, pos b: &B) with(B: Source)",
            &conflicts,
        ),
        // `A` can be a type whose own `Item` is `A`.
        (
            "<A>(pos a: &A, pos b: &A) with(A: Source)",
            "<B>(pos a: &B, pos b: &B(Source).Item) with(B: Source)",
            &conflicts,
        ),
    ] {
        assert_eq!(arms(first, second), expected, "{first} {second}");
    }

    let implementations = |decided: &str| {
        errors(&format!(
            "impl First = Pair<A, {decided}>(Shown) with(A: Marked) {{}} impl Second = Pair<Wrap<B>, B>(Shown) {{}}"
        ))
    };

    assert_eq!(implementations("i32"), []);
    assert_eq!(implementations("u8"), [DiagnosticKind::CheckingOverlappingImplementation; 2]);
}

#[test]
fn arms_differ_by_type_equalities_that_never_hold_together() {
    let conflicts =
        ["first", "second"].map(|arm| (DiagnosticKind::CheckingConflictingCallableOverloadSignature, arm.to_owned()));

    for (first, second, conflict) in [
        // No type is a borrow of itself, so a source gives either values or borrows of them.
        (
            "<T, I>(pos to: &T, pos from: I) with(I: Source, I(Source).Item == T)",
            "<T, I>(pos to: &T, pos from: I) with(I: Source, I(Source).Item == &T)",
            false,
        ),
        (
            "<T, I>(pos to: &T, pos from: &I) with(&I: Source, (&I)(Source).Item == T)",
            "<T, I>(pos to: &T, pos from: I) with(I: Source, I(Source).Item == &T)",
            false,
        ),
        // Of these two arms, only the second one has a constraint, which never holds for `&[T]`.
        (
            "<T>(pos to: &T, pos from: &[T])",
            "<T, I>(pos to: &T, pos from: I) with(I: Source, I(Source).Item == T)",
            false,
        ),
        (
            "<T>(pos to: &T, pos from: &[T])",
            "<T, I>(pos to: &T, pos from: I) with(I: Source, I(Source).Item == &T)",
            true,
        ),
        ("<T>(pos value: T) with(T == i32)", "<T>(pos value: T) with(T == u8)", false),
        ("<T>(pos value: T) with(T == i32)", "<T>(pos value: T) with(T == i32)", true),
        ("<T>(pos value: T) with(T == i32)", "<T>(pos value: T)", true),
        // The members can be different ones, or the sources can.
        (
            "<T, I>(pos to: &T, pos from: I) with(I: Source, I(Source).Item == T)",
            "<T, I>(pos to: &T, pos from: I) with(I: Source, I(Source).Other == &T)",
            true,
        ),
        (
            "<T, I, J>(pos to: &T, pos a: I, pos b: J) with(I: Source, J: Source, I(Source).Item == T)",
            "<T, I, J>(pos to: &T, pos a: I, pos b: J) with(I: Source, J: Source, J(Source).Item == &T)",
            true,
        ),
        // A type can be a borrow of a member of itself.
        (
            "<T>(pos value: T) with(T: Source, T == &T(Source).Item)",
            "<T>(pos value: T) with(T: Source)",
            true,
        ),
        (
            "<T, U>(pos a: T, pos b: U) with(T: Source, U: Source, T == T(Source).Item)",
            "<T, U>(pos a: T, pos b: U) with(T: Source, U: Source, U == U(Source).Item, T(Source).Item == U)",
            true,
        ),
    ] {
        let source = format!(
            "module app;
            trait Source {{ type Item; type Other; }}
            impl SliceSource = &[E](Source) {{ type Item = &E; type Other = bool; }}
            func first{first};
            func second{second};
            overload both = {{ first, second }}"
        );

        let expected = if conflict { conflicts.to_vec() } else { Vec::new() };

        assert_eq!(source_errors(&source), expected, "{source}");
    }
}

#[test]
fn methods_differ_by_type_equalities_about_the_parameter_of_their_type() {
    for (first, second, conflict) in [
        ("with(T == i32)", "with(T == u8)", false),
        ("with(T == i32)", "", true),
        ("with(T == i32)", "with(T == i32)", true),
    ] {
        let source = format!(
            "module app;
            struct Bag<T> {{
                value: T;
                func first(pos other: i32) {first} {{}}
                func second(pos other: i32) {second} {{}}
                overload both = {{ first, second }}
            }}"
        );

        let expected = if conflict {
            ["first", "second"]
                .map(|arm| (DiagnosticKind::CheckingConflictingCallableOverloadSignature, arm.to_owned()))
                .to_vec()
        } else {
            Vec::new()
        };

        assert_eq!(source_errors(&source), expected, "{source}");
    }
}

#[test]
fn a_call_selects_the_arm_whose_type_equality_holds() {
    assert_eq!(
        source_errors(
            "module app;
            func put_value<T, I>(pos to: &mut T, pos from: I) -> bool
                with(I: Iterable, I(Iterable).Element == T, I(Iterable).Cursor: IndependentIterator, disposable<I(Iterable).Cursor>(), disposable<T>())
            { for value in move from { to.* = value; } return true; }
            func put_copy<T, I>(pos to: &mut T, pos from: I) -> i32
                with(T: Copyable, I: Iterable, I(Iterable).Element == &T, disposable<I(Iterable).Cursor>())
            { for value in move from { to.* = value.*; } return 1; }
            overload put = { put_value, put_copy }
            func main() {
                let mut number: i32 = 0;
                let numbers: [i32; 3] = [1, 2, 3];
                let moved: bool = put(&mut number, [1, 2, 3]);
                let ranged: bool = put(&mut number, 0..3);
                let copied: i32 = put(&mut number, &numbers);
                let sliced: i32 = put(&mut number, &numbers[0..2]);
            }"
        ),
        []
    );
}
