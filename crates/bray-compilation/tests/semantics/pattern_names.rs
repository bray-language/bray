use super::support::fixtures::source_errors;
use super::support::traversal::{first_expression, first_pattern_reference};
use crate::test_support::{assert_type_representation, compilation, pattern_compilation, source_callable_body_key};
use bray_bound_tree::{BoundExpression, BoundReferenceTarget, SemanticSelection};
use bray_compiler_known::RepresentationRole;
use bray_diagnostics::{DiagnosticKind, DiagnosticNoteKind};

#[test]
fn late_typed_match_subjects_resolve_contextual_variants() {
    let compilation = compilation(concat!(
        "module app;\n",
        "union Choice\n",
        "{\n",
        "    First;\n",
        "}\n",
        "func main()\n",
        "{\n",
        "    match make_choice()\n",
        "    {\n",
        "        case First\n",
        "        {\n",
        "            First;\n",
        "        }\n",
        "    }\n",
        "}\n",
        "func make_choice() -> Choice\n",
        "{\n",
        "    return First;\n",
        "}\n",
    ));

    let key = source_callable_body_key(&compilation);

    let bound = match compilation.bound_unit(key.clone()) {
        Ok(bound) => bound,
        Err(error) => panic!("late subject pattern must bind: {error:?}"),
    };

    let Some(reference) = first_pattern_reference(bound.value()) else {
        panic!("variant arm body must retain a deferred pattern reference");
    };

    let selections = match compilation.semantic_selections(key.clone()) {
        Ok(selections) => selections,
        Err(error) => panic!("late subject selections must be available: {error:?}"),
    };

    assert_eq!(selections.value().expression(reference), None);

    assert!(
        crate::test_support::diagnostic_kinds(selections.diagnostics())
            .contains(&DiagnosticKind::BindingUnresolvedName)
    );

    let analysis = match compilation.patterns(key) {
        Ok(analysis) => analysis,
        Err(error) => panic!("late subject pattern analysis must be available: {error:?}"),
    };

    let [coverage] = analysis.value().matches() else {
        panic!("test source must contain one match expression");
    };

    assert!(coverage.is_exhaustive(), "{analysis:?}");
    assert!(analysis.value().binding_types().is_empty());
    assert!(!analysis.value().is_recovered());

    assert!(analysis.diagnostics().is_empty(), "{:?}", analysis.diagnostics());
}

#[test]
fn nested_variant_patterns_resolve_against_the_nested_subject() {
    let compilation = compilation(concat!(
        "module app;\n",
        "union Inner\n",
        "{\n",
        "    First;\n",
        "}\n",
        "union Outer\n",
        "{\n",
        "    Wrap(value: Inner);\n",
        "}\n",
        "func main(value: Outer)\n",
        "{\n",
        "    match value\n",
        "    {\n",
        "        case Wrap(value = First)\n",
        "        {\n",
        "        }\n",
        "    }\n",
        "}\n",
    ));

    let analysis = crate::support::fixtures::source_callable_patterns(&compilation);

    assert!(analysis.value().binding_types().is_empty());
    assert!(!analysis.value().is_recovered());

    assert!(analysis.diagnostics().is_empty(), "{:?}", analysis.diagnostics());
}

#[test]
fn late_typed_bare_bindings_become_visible_after_pattern_resolution() {
    let compilation = compilation(concat!(
        "module app;\n",
        "func main()\n",
        "{\n",
        "    match make_value()\n",
        "    {\n",
        "        case captured\n",
        "        {\n",
        "            captured;\n",
        "        }\n",
        "    }\n",
        "}\n",
        "func make_value() -> bool\n",
        "{\n",
        "    return true;\n",
        "}\n",
    ));

    let key = source_callable_body_key(&compilation);

    let bound = match compilation.bound_unit(key.clone()) {
        Ok(bound) => bound,
        Err(error) => panic!("late binding pattern must bind: {error:?}"),
    };

    let Some(binding) = bound
        .value()
        .local_symbols()
        .bindings()
        .iter()
        .find(|binding| binding.name().as_str() == "captured")
        .map(bray_symbols::LocalBindingSymbol::id)
    else {
        panic!("late binding pattern must retain its candidate identity");
    };

    let Some(reference) = first_pattern_reference(bound.value()) else {
        panic!("arm body must retain a deferred pattern reference");
    };

    let selections = match compilation.semantic_selections(key.clone()) {
        Ok(selections) => selections,
        Err(error) => panic!("late binding selections must be available: {error:?}"),
    };

    assert_eq!(
        selections.value().expression(reference),
        Some(&SemanticSelection::Reference(BoundReferenceTarget::Local(binding.into())))
    );

    let analysis = match compilation.patterns(key) {
        Ok(analysis) => analysis,
        Err(error) => panic!("late binding pattern analysis must be available: {error:?}"),
    };

    let Some(binding_type) = analysis.value().binding_type(binding) else {
        panic!("resolved binding must publish its checked type");
    };

    assert_type_representation(&compilation, binding_type.ty(), RepresentationRole::ScalarBool);

    assert!(analysis.diagnostics().is_empty(), "{:?}", analysis.diagnostics());
}

#[test]
fn nearer_locals_shadow_contextual_pattern_candidates() {
    let compilation = compilation(concat!(
        "module app;\n",
        "union Choice\n",
        "{\n",
        "    selected;\n",
        "}\n",
        "func main()\n",
        "{\n",
        "    match make_choice()\n",
        "    {\n",
        "        case selected\n",
        "        {\n",
        "            let selected: bool = true;\n",
        "            selected;\n",
        "        }\n",
        "    }\n",
        "}\n",
        "func make_choice() -> Choice\n",
        "{\n",
        "    return .selected;\n",
        "}\n",
    ));

    let key = source_callable_body_key(&compilation);

    let bound = match compilation.bound_unit(key.clone()) {
        Ok(bound) => bound,
        Err(error) => panic!("shadowed contextual pattern must bind: {error:?}"),
    };

    assert_eq!(first_pattern_reference(bound.value()), None);
    assert!(bound.diagnostics().is_empty(), "{:?}", bound.diagnostics());

    let types = match compilation.expression_types(key) {
        Ok(types) => types,
        Err(error) => panic!("shadowed contextual pattern types must be available: {error:?}"),
    };

    let Some(reference) = first_expression(bound.value(), |expression| {
        matches!(
            expression,
            BoundExpression::Name(name)
                if matches!(name.target(), BoundReferenceTarget::Local(_))
        )
    }) else {
        panic!("shadowing local reference must remain bound");
    };

    let Some(result) = types.value().expression(reference) else {
        panic!("shadowing local reference must have a final type");
    };

    assert_type_representation(&compilation, result.ty(), RepresentationRole::ScalarBool);

    assert!(
        !crate::test_support::diagnostic_kinds(types.diagnostics()).contains(&DiagnosticKind::BindingUnresolvedName),
        "{:?}",
        types.diagnostics()
    );
}

#[test]
fn patterns_introduce_bare_bindings_after_pattern_name_resolution_fails() {
    let compilation = pattern_compilation(concat!(
        "    let value: bool = true;\n",
        "    match value\n",
        "    {\n",
        "        case captured\n",
        "        {\n",
        "            captured;\n",
        "        }\n",
        "    }\n",
    ));

    let key = source_callable_body_key(&compilation);

    let bound = match compilation.bound_unit(key.clone()) {
        Ok(bound) => bound,
        Err(error) => panic!("bare binding pattern must bind: {error:?}"),
    };

    let Some(captured) = bound
        .value()
        .local_symbols()
        .bindings()
        .iter()
        .find(|binding| binding.name().as_str() == "captured")
        .map(bray_symbols::LocalBindingSymbol::id)
    else {
        panic!("bare pattern must introduce the captured local");
    };

    assert!(bound.diagnostics().is_empty(), "{:?}", bound.diagnostics());

    let analysis = match compilation.patterns(key) {
        Ok(analysis) => analysis,
        Err(error) => panic!("bare binding pattern analysis must be available: {error:?}"),
    };

    let Some(binding) = analysis
        .value()
        .binding_types()
        .iter()
        .copied()
        .find(|binding| binding.binding() == captured)
    else {
        panic!("bare binding pattern must publish the captured binding type");
    };

    assert_type_representation(&compilation, binding.ty(), RepresentationRole::ScalarBool);

    assert!(analysis.diagnostics().is_empty(), "{:?}", analysis.diagnostics());
}

#[test]
fn a_variant_of_a_nullable_subject_needs_the_pattern_of_a_present_value() {
    for test in [
        "match value { case North { return 1; } case _ { return 2; } }",
        "match value { case .North { return 1; } case _ { return 2; } }",
        "match value { case North | South { return 1; } case _ { return 2; } }",
        "if let North = value { return 1; } return 2;",
        "return if value matches North { yield 1; } else { yield 2; };",
    ] {
        for ty in ["Direction?", "&Direction?", "(&Direction)?", "Direction??"] {
            let source = format!(
                "
                module app;

                union Direction {{ North; South; }}

                func turn(pos value: {ty}) -> i32 {{ {test} }}
                "
            );

            let compilation = compilation(&source);
            let diagnostics = compilation.check_diagnostics();

            assert!(!diagnostics.is_empty(), "{source}");

            for diagnostic in diagnostics.iter() {
                assert_eq!(diagnostic.kind(), DiagnosticKind::CheckingIncompatiblePattern, "{source}");

                assert!(
                    diagnostic
                        .notes()
                        .iter()
                        .any(|note| note.kind() == DiagnosticNoteKind::MatchPresentValue),
                    "{source}: {diagnostic:?}"
                );
            }
        }
    }

    let accepted = compilation(
        "
        module app;

        union Direction { North; South; }

        func turn(pos value: Direction?) -> i32
        {
            return match value { case ?North { yield 1; } case ?South { yield 2; } case none { yield 3; } };
        }

        func rest(pos value: Direction?) -> bool
        {
            return match value { case ?_ { yield true; } case other { yield other matches none; } };
        }
        ",
    );

    let diagnostics = accepted.check_diagnostics();

    assert!(diagnostics.is_empty(), "{diagnostics:?}");
}

#[test]
fn bare_variants_never_activate_provisional_bindings_for_guards_or_bodies() {
    let compilation = compilation(concat!(
        "module app;\n",
        "union Choice\n",
        "{\n",
        "    First;\n",
        "}\n",
        "func main(value: Choice)\n",
        "{\n",
        "    match value\n",
        "    {\n",
        "        case First when First\n",
        "        {\n",
        "            First;\n",
        "        }\n",
        "    }\n",
        "}\n",
    ));

    let key = source_callable_body_key(&compilation);

    let bound = match compilation.bound_unit(key) {
        Ok(bound) => bound,
        Err(error) => panic!("bare variant references must bind: {error:?}"),
    };

    assert!(bound.value().local_symbols().bindings().is_empty());

    let contextual_variants = bound
        .value()
        .view()
        .expressions_in(bound.value().root())
        .filter(|(_, expression)| matches!(expression, BoundExpression::UnqualifiedVariant(_)))
        .count();

    assert_eq!(contextual_variants, 2);
}

#[test]
fn patterns_do_not_treat_bare_variant_alternatives_as_bindings() {
    let compilation = compilation(concat!(
        "module app;\n",
        "union Choice\n",
        "{\n",
        "    First;\n",
        "    Second;\n",
        "}\n",
        "func main(value: Choice)\n",
        "{\n",
        "    match value\n",
        "    {\n",
        "        case First | Second\n",
        "        {\n",
        "        }\n",
        "    }\n",
        "}\n",
    ));

    let key = source_callable_body_key(&compilation);

    let bound = match compilation.bound_unit(key.clone()) {
        Ok(bound) => bound,
        Err(error) => panic!("bare variant alternatives must bind: {error:?}"),
    };

    assert!(bound.value().local_symbols().bindings().is_empty());
    assert!(bound.diagnostics().is_empty(), "{:?}", bound.diagnostics());

    let analysis = match compilation.patterns(key) {
        Ok(analysis) => analysis,
        Err(error) => panic!("bare variant alternative analysis must be available: {error:?}"),
    };

    let [coverage] = analysis.value().matches() else {
        panic!("test source must contain one match expression");
    };

    assert!(coverage.is_exhaustive(), "{analysis:?}");

    assert!(analysis.diagnostics().is_empty(), "{:?}", analysis.diagnostics());
}

#[test]
fn pattern_binding_reports_ambiguous_lexical_and_subject_candidates() {
    let compilation = compilation(concat!(
        "module app;\n",
        "const First: bool = true;\n",
        "union Choice\n",
        "{\n",
        "    First;\n",
        "}\n",
        "func main(value: Choice)\n",
        "{\n",
        "    match value\n",
        "    {\n",
        "        case First\n",
        "        {\n",
        "        }\n",
        "    }\n",
        "}\n",
    ));

    let key = source_callable_body_key(&compilation);

    let bound = match compilation.bound_unit(key) {
        Ok(bound) => bound,
        Err(error) => panic!("ambiguous pattern must recover: {error:?}"),
    };

    assert_eq!(
        crate::test_support::diagnostic_kinds(bound.diagnostics()),
        [DiagnosticKind::BindingAmbiguousName]
    );

    assert!(bound.value().local_symbols().bindings().is_empty());
}

#[test]
fn a_struct_pattern_on_another_type_still_binds_its_names() {
    let header = "module app; union Choice { Empty; Full(value: u32); }";

    for (body, pattern) in [
        ("func f() { match 5 { case { x } {} } }", "{ x }"),
        ("func f() { match 5 { case { x, .. } {} } }", "{ x, .. }"),
        ("func f(pos choice: Choice) { match choice { case { x } {} } }", "{ x }"),
    ] {
        let errors = crate::support::fixtures::source_errors(&format!("{header} {body}"));

        assert_eq!(
            errors,
            [(DiagnosticKind::CheckingIncompatiblePattern, pattern.to_owned())],
            "{body}"
        );
    }
}

#[test]
fn a_borrowed_subject_supplies_its_bare_variants() {
    for subject in ["Choice", "&Choice", "&mut Choice"] {
        let compilation = compilation(&format!(
            r#"module app;

union Choice {{ Empty; Full(pos value: u32); }}

func number(pos choice: {subject}) -> u32
{{
    return match choice
    {{
        case Empty {{ yield 0; }}
        case Full(_) {{ yield 1; }}
    }};
}}

func is_empty(pos choice: {subject}) -> bool
{{
    return choice matches Empty;
}}
"#
        ));

        assert!(
            compilation.check_diagnostics().is_empty(),
            "{subject}: {:#?}",
            compilation.check_diagnostics()
        );
    }
}

#[test]
fn a_subject_with_another_name_for_its_type_supplies_its_bare_variants() {
    let compilation = compilation(
        r#"module app;

union Choice { Empty; Full(pos value: u32); }

trait Source
{
    type Item;
}

impl Choice
{
    func number() -> u32
    {
        return match self
        {
            case Empty { yield 0; }
            case Full(value) { yield value; }
        };
    }

    func is_empty() -> bool
    {
        return self matches Empty;
    }

    func has_value() -> bool
    {
        if let Empty = self
        {
            return false;
        }

        return true;
    }

    consume func into_number() -> u32
    {
        return match consume self
        {
            case Empty { yield 0; }
            case Full(value) { yield value; }
        };
    }
}

func item_number<T>(pos item: &T(Source).Item) -> u32
    with(T: Source, T(Source).Item == Choice)
{
    return match item
    {
        case Empty { yield 0; }
        case Full(value) { yield value; }
    };
}
"#,
    );

    assert!(
        compilation.check_diagnostics().is_empty(),
        "{:#?}",
        compilation.check_diagnostics()
    );
}

#[test]
fn an_arm_can_name_the_variant_that_it_matches() {
    let header = r#"module app;

@parts(Copyable)
union Choice { Empty; Full(pos value: u32); }

struct Holder { choice: Choice; }

func make() -> Choice { return Empty; }
func number(pos choice: Choice) -> u32 { return 1; }
func number_of(pos holder: Holder) -> u32 { return 1; }

"#;

    for subject in ["choice", "holder.choice", "make()"] {
        for (result, value) in [
            ("Choice", "Empty"),
            ("Choice?", "Empty"),
            ("Choice", "{ yield Empty; }"),
            ("Holder", "{ choice = Empty }"),
            ("u32", "number(Empty)"),
            ("u32", "number_of({ choice = Empty })"),
        ] {
            let source = format!(
                r#"{header}func answer(pos choice: Choice, pos holder: Holder) -> {result}
{{
    match {subject}
    {{
        case Empty {{ return {value}; }}
        case _ {{ panic("full"); }}
    }}
}}
"#
            );

            assert_eq!(crate::support::fixtures::source_errors(&source), [], "{subject}: {value}");
        }

        for body in [
            "return match SUBJECT { case Empty { yield Empty; } case Full(value) { yield Full(value); } };",
            "if let Empty = SUBJECT { return Empty; } return Full(1);",
            "match SUBJECT { case Empty { let next: Choice = Empty; return next; } case _ { return Full(1); } }",
        ] {
            let body = body.replace("SUBJECT", subject);

            let source =
                format!("{header}func answer(pos choice: Choice, pos holder: Holder) -> Choice {{ {body} }}\n");

            assert_eq!(crate::support::fixtures::source_errors(&source), [], "{body}");
        }
    }
}

#[test]
fn a_matched_variant_without_an_expected_union_stays_unresolved() {
    let header = "module app; union Choice { Empty; Full(pos value: u32); } func make() -> Choice { return Empty; }";

    for body in [
        "match make() { case Empty { let next = Empty; } case _ {} }",
        "match make() { case Empty { let next: u32 = Empty; } case _ {} }",
        "match make() { case Empty { Empty; } case _ {} }",
    ] {
        assert_eq!(
            crate::support::fixtures::source_errors(&format!("{header} func f() {{ {body} }}")),
            [(DiagnosticKind::BindingUnresolvedName, "Empty".to_owned())],
            "{body}"
        );
    }
}

/// Declares the union `Operation`, in which `Add` is also the name of a built-in trait and `Star` the name of a struct.
const OPERATION: &str = r#"
module app;

struct Star
{
    size: i32;
}

union Operation
{
    Add;
    Star;
    Less(pos value: i32);
    Multiply(pos value: i32);
}
"#;

#[test]
fn a_type_or_a_trait_does_not_hide_a_variant_where_a_value_is_needed() {
    for function in [
        "func make() -> Operation { return Add; }",
        "func make() -> Operation { return Star; }",
        "func make() -> Operation { return (Star); }",
        "func make() -> Operation { return Multiply(1); }",
        "func make() -> Operation? { return Star; }",
        "struct Weight { amount: i32; } func weigh(pos operation: Operation) -> Weight { return { amount = 1 }; } func test() -> i32 { return weigh(Add).amount; }",
        "func make() -> box Operation { return box(Add); }",
        "func make(pos first: bool) -> Operation { return if first { yield Add; } else { yield Star; }; }",
        "func make(pos operation: Operation) -> Operation { return match operation { case Add { yield Star; } case other { yield other; } }; }",
        // The struct keeps its name wherever the struct is meant.
        "func make() -> i32 { let star = Star { size = 1 }; return star.size; }",
    ] {
        assert_eq!(source_errors(&format!("{OPERATION}\n{function}\n")), [], "{function}");
    }
}

#[test]
fn a_type_or_a_trait_is_no_value_without_a_variant_of_its_name() {
    for function in [
        "func make() -> i32 { return Star; }",
        "func make() -> Star { return Star; }",
        "func make() -> i32 { return Add; }",
        "func make() { let operation = Star; }",
        "func make() -> i32 { return Multiply(1); }",
        "func make() -> Operation { return Subtract; }",
    ] {
        let errors = source_errors(&format!("{OPERATION}\n{function}\n"));

        assert!(
            matches!(errors.as_slice(), [(DiagnosticKind::BindingWrongNameKind, _)]),
            "{function}: {errors:?}"
        );
    }
}

#[test]
fn a_nested_pattern_matches_a_variant_with_the_name_of_a_type_or_a_trait() {
    for function in [
        "func test(pos value: Operation?) -> i32 { return match value { case ?Add { yield 1; } case _ { yield 2; } }; }",
        "func test(pos value: Operation?) -> i32 { return match value { case ?Star { yield 1; } case _ { yield 2; } }; }",
        "func test(pos value: (Operation, i32)) -> i32 { return match value { case (Star, _) { yield 1; } case _ { yield 2; } }; }",
        "func test(pos value: (Operation, Operation)) -> i32 { return match value { case (Star, Star) { yield 1; } case _ { yield 2; } }; }",
        "func test(pos value: (Operation, Operation)) -> i32 { return match value { case (Star, _) | (_, Add) { yield 1; } case _ { yield 2; } }; }",
        "func test(pos value: (Operation, Operation)) -> i32 { return match value { case (Less(one), _) | (_, Less(one)) { yield one; } case _ { yield 2; } }; }",
        "func test(pos value: Operation?) -> Operation { return match value { case ?Star { yield Star; } case _ { yield Add; } }; }",
        "func test(pos value: Operation?) -> bool { return value matches ?Star; }",
    ] {
        assert_eq!(source_errors(&format!("{OPERATION}\n{function}\n")), [], "{function}");
    }
}

#[test]
fn a_variable_with_a_used_name_gives_one_error_however_often_it_is_used() {
    for function in [
        "func test() -> i32 { let Star = 1; return Star + Star; }",
        "func test() -> i32 { let Star: i32 = 1; return Star; }",
        "func test() -> i32 { const Star: i32 = 1; return Star; }",
        "func test() -> i32 { let (Star, other) = (1, 2); return Star + other; }",
        "func test() -> i32 { let first = true; let first = 1; return first + 1; }",
        "func test() { for Star in 0..3 { _ = Star + 1; } }",
        "func test(pos value: i32?) -> i32 { if let ?Star = value { return Star; } return 1; }",
        "func test(pos value: i32?) -> i32 { return match value { case ?Star { yield Star; } case _ { yield 2; } }; }",
        "func test(pos value: (i32, i32)) -> i32 { return match value { case (Star, _) { yield Star + 1; } }; }",
        "func test() -> i32 { let target = 1; return target + target; }",
        "func test(pos value: i32) -> i32 { return match value { case target { yield target + 1; } }; }",
        "func test(pos value: i32?) -> i32 { if let ?target = value { return target; } return 1; }",
        "func test(pos value: (i32, i32)) -> i32 { return match value { case (target, _) { yield target; } }; }",
    ] {
        let errors = source_errors(&format!("{OPERATION}\n{function}\n"));

        assert!(
            matches!(errors.as_slice(), [(DiagnosticKind::BindingNameAlreadyDefined, _)]),
            "{function}: {errors:?}"
        );
    }
}

#[test]
fn a_nested_pattern_cannot_take_a_used_name_for_a_new_variable() {
    for function in [
        "func test(pos value: i32?) -> i32 { return match value { case ?Star { yield 1; } case _ { yield 2; } }; }",
        "func test(pos value: i32?) -> i32 { return match value { case ?Add { yield 1; } case _ { yield 2; } }; }",
        "func test(pos value: (i32, i32)) -> i32 { return match value { case (one, one) { yield one; } }; }",
        "func test(pos value: (i32, Operation)) -> i32 { return match value { case (Star, Star) { yield 1; } case _ { yield 2; } }; }",
    ] {
        let errors = source_errors(&format!("{OPERATION}\n{function}\n"));

        assert!(
            matches!(errors.as_slice(), [(DiagnosticKind::BindingNameAlreadyDefined, _)]),
            "{function}: {errors:?}"
        );
    }
}

#[test]
fn alternatives_are_compared_without_the_names_of_variants() {
    for function in [
        "func test(pos value: (i32, i32)) -> i32 { return match value { case (one, 1) | (1, two) { yield 1; } case _ { yield 2; } }; }",
        "func test(pos value: (Operation, i32)) -> i32 { return match value { case (Star, one) | (Add, _) { yield 1; } case _ { yield 2; } }; }",
        "func test(pos value: i32) -> i32 { return match value { case one | two { yield 1; } }; }",
    ] {
        let source = format!("{OPERATION}\n{function}\n");
        let compilation = compilation(&source);

        bray_testing::assert_goal_state_diagnostic_kind(
            compilation.check_diagnostics(),
            DiagnosticKind::BindingIncoherentAlternativePattern,
        );

        assert_eq!(source_errors(&source).len(), 1, "{function}");
    }
}
