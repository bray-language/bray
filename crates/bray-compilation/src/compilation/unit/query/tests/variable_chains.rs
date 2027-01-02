use bray_checker::{DefaultExpressionSemanticChecker, ExpressionSemanticChecker, semantic_unit_context};

use crate::compilation::unit::{ExpressionCheck, expression_candidates_in_syntax};
use crate::test_support::{compilation, source_callable_body_key};

/// Checks a function in which each variable's type depends on an operation on the variable before it.
fn check_variable_chain(length: usize) -> (usize, usize) {
    let links = (0..length)
        .map(|index| {
            format!(
                "let pair{index} = {{ yield value{index}; }}; let value{} = pair{index}.0;",
                index + 1
            )
        })
        .collect::<String>();

    check_function(&format!(
        "module app; func run(pos value0: (((((((((i32, i32), i32), i32), i32), i32), i32), i32), i32), i32)) {{ {links} }}"
    ))
}

/// Checks the function of a module. Returns how many expressions the function has, and how many all checks went through
/// together.
fn check_function(source: &str) -> (usize, usize) {
    let compilation = compilation(source);

    let key = source_callable_body_key(&compilation);
    let cancellation = crate::fact::CancellationToken::new();

    let bound = compilation.bound_unit(key.clone()).expect("the function must bind");

    let declared = compilation
        .declared_value_type_templates(key.clone())
        .expect("the declared types must bind");

    let binding_context = compilation
        .binding_context_for(&key, &cancellation)
        .expect("the function must have a binding context");

    let candidates = expression_candidates_in_syntax(&binding_context, bound.value(), None)
        .expect("the candidates of the function must bind");

    let context = compilation
        .checker_context_for(&key, &cancellation)
        .expect("the function must have a checker context");

    let semantic_context = semantic_unit_context(context.symbols(), bound.value());
    let request = bray_checker::CheckerUnitView::new(bound.value(), &semantic_context, &context);

    let input = DefaultExpressionSemanticChecker
        .prepare_expression_check(request, declared.value(), &[], &[], candidates.value())
        .expect("the check of the function must have its input");

    let check = ExpressionCheck {
        compilation: &compilation,
        binding_context: &binding_context,
        request,
        input: &input,
        is_declared_contract: false,
        cancellation: &cancellation,
        checked_expressions: Default::default(),
    };

    let result = check.run().expect("the function must complete its check");

    assert!(result.diagnostics().is_empty(), "{:#?}", result.diagnostics());

    (bound.value().tree().expressions().len(), check.checked_expressions.get())
}

#[test]
fn a_chain_of_variables_checks_each_expression_a_few_times() {
    let (expressions, checked) = check_variable_chain(9);

    assert!(checked <= 6 * expressions, "{checked} checks of {expressions} expressions");
}

#[test]
fn members_of_a_parameter_need_no_repeated_check() {
    let (expressions, checked) =
        check_function("module app; func run(pos value: ((i32, i32), i32)) -> i32 { return value.0.1 + value.1; }");

    assert_eq!(checked, expressions);
}

#[test]
fn a_construction_repeats_no_check_of_the_statements_before_it() {
    let statements = "count += values.0; if count > 3 { count = values.1; }".repeat(20);

    let check = |statements: &str| {
        check_function(&format!(
            "module app; struct Pair {{ first: i32; second: i32; }} \
             func run(pos values: (i32, i32)) -> Pair \
             {{ let mut count: i32 = 0; {statements} return {{ first = count, second = values.0 }}; }}"
        ))
    };

    let (expressions, checked) = check(&statements);

    let (few_expressions, few_checked) = check("");

    assert_eq!(checked - few_checked, expressions - few_expressions);
}
