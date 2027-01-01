//! Exits from the body of a `with` expression whose `exit` can return an error.

use bray_diagnostics::{Diagnostic, DiagnosticKind, DiagnosticNote, DiagnosticNoteKind, SeverityKind};
use bray_messages::DiagnosticRenderer;
use bray_testing::assert_goal_state_diagnostic_kind;

use crate::test_support::compilation;

const LOCK: &str = "
    struct Lock
    {
        enter() -> u32 { return 1; }

        exit(pos count: u32) -> Result<unit, bool>
        {
            if count == 0
            {
                return Error(true);
            }

            return Ok(unit);
        }
    }

    struct Quiet
    {
        enter() -> u32 { return 1; }

        exit(pos count: u32) -> Result<unit, bool>
            executes(pure, total)
            ensures(result matches Ok(_))
        {
            return Ok(unit);
        }
    }";

/// Returns the source line of each exit that loses an error, and fails for any other error.
fn lost(body: &str) -> Vec<String> {
    let source = format!("module app;{LOCK}\n{body}");
    let compilation = compilation(&source);

    compilation
        .check_diagnostics()
        .iter()
        .filter(|diagnostic| diagnostic.severity() == SeverityKind::Error)
        .map(|diagnostic| {
            assert_eq!(
                diagnostic.kind(),
                DiagnosticKind::CheckingScopedExitErrorLost,
                "{body}: {diagnostic:#?}"
            );

            let span = diagnostic.primary_span().expect("the error names the exit");
            let start = usize::try_from(compilation.text_span(span).start().bytes()).expect("a source offset fits");
            let line = source[..start].rfind('\n').map_or(0, |line| line + 1);

            source[line..].lines().next().expect("the exit has a line").trim().to_owned()
        })
        .collect()
}

#[test]
fn a_successful_exit_cant_lose_an_error() {
    for (exit, result) in [
        ("return 3;", "u32"),
        ("return Ok(3);", "Result<u32, bool>"),
        ("return outcome;", "Result<u32, bool>"),
        ("return none;", "u32?"),
    ] {
        for (execution, access) in [("", ""), ("async ", "await ")] {
            let body = format!(
                "{execution}func leave(pos lock: Lock, pos stop: bool, pos outcome: Result<u32, bool>) -> {result}
                {{
                    let ended: Result<unit, bool> = with count = lock
                    {{
                        if stop
                        {{
                            {exit}
                        }}
                    }};

                    panic(\"later\");
                }}"
            );

            assert_eq!(lost(&body), [exit], "{access}{body}");
        }
    }
}

#[test]
fn leaving_the_loop_around_a_scope_cant_lose_an_error() {
    let body = "func leave(pos lock: &Lock, pos stop: bool)
        {
            loop
            {
                _ = with count = lock
                {
                    if stop
                    {
                        break;
                    }

                    continue;
                };
            }
        }";

    assert_eq!(lost(body), ["break;", "continue;"]);
}

#[test]
fn the_propagation_of_none_cant_lose_an_error() {
    let body = "func leave(pos lock: Lock, pos input: u32?) -> u32?
        {
            _ = with count = lock
            {
                _ = input?;
            };

            return 1;
        }";

    assert_eq!(lost(body), ["_ = input?;"]);
}

#[test]
fn each_scope_that_a_return_leaves_has_its_own_error() {
    let body = "func leave(pos outer: Lock, pos quiet: Quiet, pos inner: Lock) -> u32
        {
            _ = with first = outer
            {
                _ = with second = quiet
                {
                    _ = with third = inner
                    {
                        return 3;
                    };
                };
            };

            return 1;
        }";

    assert_eq!(lost(body), ["return 3;", "return 3;"]);
}

#[test]
fn a_failing_exit_reports_the_error_of_the_scope() {
    for exit in [
        "return Error(false);",
        "try outcome;",
        "panic(\"stop\");",
        "match consume outcome { case Error(error) { return Error(error); } case Ok(_) {} }",
    ] {
        let body = format!(
            "func leave(pos lock: Lock, pos outcome: Result<u32, bool>) -> Result<unit, bool>
            {{
                return with count = lock
                {{
                    {exit}
                }};
            }}"
        );

        assert_eq!(lost(&body), Vec::<String>::new(), "{body}");
    }
}

#[test]
fn a_body_can_yield_and_move_control_inside_itself() {
    let body = "func stay(pos lock: Lock, pos stop: bool, pos input: Result<u32, bool>) -> Result<u32, bool>
        {
            let value: Result<u32, bool> = with count = lock
            {
                loop
                {
                    if stop
                    {
                        break;
                    }
                }

                _ = catch
                {
                    panic(\"inside\");
                };

                yield if stop
                {
                    yield 1;
                }
                else
                {
                    yield 2;
                };
            };

            return value;
        }";

    assert_eq!(lost(body), Vec::<String>::new());
}

#[test]
fn an_exit_that_cant_fail_allows_every_exit() {
    let body = "func leave(pos lock: Quiet) -> u32
        {
            _ = with count = lock
            {
                return count;
            };

            return 1;
        }";

    assert_eq!(lost(body), Vec::<String>::new());
}

#[test]
fn the_error_shows_the_binding_and_says_to_yield() {
    let source = format!(
        "module app;{LOCK}
        func leave(pos lock: Lock) -> u32
        {{
            _ = with held = lock
            {{
                return 3;
            }};

            return 1;
        }}"
    );

    let compilation = compilation(&source);

    assert_goal_state_diagnostic_kind(compilation.check_diagnostics(), DiagnosticKind::CheckingScopedExitErrorLost);

    let diagnostics = compilation.check_diagnostics().iter().collect::<Vec<_>>();

    let [diagnostic] = diagnostics.as_slice() else {
        panic!("one exit loses an error: {diagnostics:#?}");
    };

    let [related] = diagnostic.related_locations() else {
        panic!("the error shows the binding: {diagnostic:#?}");
    };

    let span = compilation.text_span(related.span());
    let offset = |offset: bray_source::TextSize| usize::try_from(offset.bytes()).expect("a source offset fits");

    assert_eq!(&source[offset(span.start())..offset(span.end())], "held");

    assert_eq!(
        Diagnostic::notes(diagnostic)
            .iter()
            .map(DiagnosticNote::kind)
            .collect::<Vec<_>>(),
        [DiagnosticNoteKind::YieldFromScopedBody]
    );
}

#[test]
fn a_value_that_cant_be_entered_is_reported_with_its_type() {
    let compilation = compilation(
        r#"
        module app;

        struct Plain { size: i32; }

        func test(pos plain: Plain)
        {
            with value = plain { _ = value; }
        }
    "#,
    );

    let errors = compilation
        .check_diagnostics()
        .errors()
        .map(|error| DiagnosticRenderer::english().render(error))
        .collect::<Vec<_>>();

    let [error] = errors.as_slice() else {
        panic!("the `with` expression has one error: {errors:#?}");
    };

    assert_eq!(
        error.notes()[0].message(),
        "`with` uses the `enter` and `exit` of a type, and app.Plain has none"
    );
}
