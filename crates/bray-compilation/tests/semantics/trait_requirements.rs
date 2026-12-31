//! What a `requires(...)` clause on a trait asks of the types that implement it, and what it gives to code that uses them.

use bray_diagnostics::{DiagnosticKind, DiagnosticNoteKind, SeverityKind};

use crate::test_support::compilation;

const SIZED: &str = "trait Sized requires(self.size() > 0) { const func size() -> usize executes(pure, total); }
    const func need(pos value: usize) requires(value > 0) executes(pure, total) {}";

/// Returns the kind of each error in a module with `declarations` after [`SIZED`], with the line of its first label. The
/// first line of `declarations` is line 1.
fn errors(declarations: &str) -> Vec<(DiagnosticKind, usize)> {
    let prefix = format!("trusted module app;\ntrusted predicate witnessed();\n{SIZED}\n");
    let source = format!("{prefix}{declarations}");
    let compilation = compilation(&source);

    compilation
        .check_diagnostics()
        .iter()
        .filter(|diagnostic| diagnostic.severity() == SeverityKind::Error)
        .map(|diagnostic| {
            let span = diagnostic.primary_span().expect("an error points at the source");
            let start = usize::try_from(compilation.text_span(span).start().bytes()).expect("a source offset fits");

            (diagnostic.kind(), source[prefix.len()..start].matches('\n').count() + 1)
        })
        .collect()
}

#[test]
fn an_implementation_is_rejected_when_the_type_does_not_prove_what_the_trait_requires() {
    let source = format!(
        "module app; {SIZED}
        struct Good requires(self.count > 0) {{ count: usize; }}
        impl GoodSized = Good(Sized) {{
            const func size() -> usize ensures(result == self.count) executes(pure, total) {{ return self.count; }}
        }}
        struct Bad {{ count: usize; }}
        impl BadSized = Bad(Sized) {{
            const func size() -> usize ensures(result == self.count) executes(pure, total) {{ return self.count; }}
        }}"
    );

    let application = compilation(&source);
    let errors = application.check_diagnostics().iter().collect::<Vec<_>>();

    let [error] = errors.as_slice() else {
        panic!("only one implementation is wrong: {errors:?}");
    };

    let span = error.primary_span().expect("an error points at the source");
    let start = usize::try_from(application.text_span(span).start().bytes()).expect("a source offset fits");

    assert_eq!(error.kind(), DiagnosticKind::CheckingRequirementNotProven);
    assert!(source[start..].starts_with("impl BadSized"), "{}", &source[start..]);

    let hint = error
        .notes()
        .iter()
        .any(|note| note.kind() == DiagnosticNoteKind::RequireConditionOfSubjectType);

    assert!(hint, "{error:?}");
}

#[test]
fn a_generic_implementation_proves_the_requirement_from_its_own_constraints() {
    let filled = "trait Filled<const M: usize> requires(self.length() >= M) {
            const func length() -> usize executes(pure, total);
        }
        struct Table<const N: usize> { values: [u32; N]; }";

    let implementation = |constraint: &str| {
        format!(
            "{filled}
        impl TableFilled = Table<N>(Filled<2>) {constraint} {{
            const func length() -> usize ensures(result == N) executes(pure, total) {{ return N; }}
        }}"
        )
    };

    assert_eq!(errors(&implementation("with(N > 1)")), []);

    assert_eq!(errors(&implementation("")), [(DiagnosticKind::CheckingRequirementNotProven, 5)]);
}

#[test]
fn a_trusted_requirement_of_a_trait_needs_trusted_evidence_from_the_type() {
    let declarations = "trusted predicate live(value: usize);
        trait Handle requires(trusted live(value = self.address())) {
            const func address() -> usize executes(pure, total);
        }
        struct Open requires(trusted live(value = self.at)) { at: usize; }
        struct Closed { at: usize; }
        impl OpenHandle = Open(Handle) {
            const func address() -> usize ensures(result == self.at) executes(pure, total) { return self.at; }
        }
        impl ClosedHandle = Closed(Handle) {
            const func address() -> usize ensures(result == self.at) executes(pure, total) { return self.at; }
        }
        func use_live(pos value: usize) requires(trusted live(value = value)) {}
        func generic<T>(pos value: &T) with(T: Handle) { trusted use_live(value.address()); }
        func viewed(pos value: &view Handle) { trusted use_live(value.address()); }
        func unrelated<T>(pos value: &T, pos other: usize) with(T: Handle) { trusted use_live(other); }";

    assert_eq!(
        errors(declarations),
        [
            (DiagnosticKind::CheckingTrustedObligationNotProven, 10),
            (DiagnosticKind::CheckingTrustedObligationNotProven, 16),
        ]
    );
}

#[test]
fn generic_code_relies_on_what_each_of_its_traits_requires() {
    let declarations = "trait Wide<const N: usize> requires(self.width() > N) {
            const func width() -> usize executes(pure, total);
        }
        struct Pair<T> { value: T; }
        func touch<T>(pos value: &mut T) with(T: Sized) {}
        func both<T>(pos value: &T) with(T: Sized, T: Wide<4>) { need(value.size()); need(value.width() - 4); }
        func part<T>(pos pair: &Pair<T>) with(T: Sized) { need(pair.value.size()); }
        func changed<T>(pos value: &mut T) with(T: Sized) { touch(value); need(value.size()); }
        func less<T>(pos value: &T) with(T: Wide<3>) { need(value.width() - 4); }";

    assert_eq!(errors(declarations), [(DiagnosticKind::CheckingRequirementNotProven, 9)]);
}

#[test]
fn code_that_uses_a_trait_view_relies_on_the_requirements_of_the_trait() {
    let declarations = "func viewed(pos value: &view Sized) { need(value.size()); }
        func changed(pos value: &mut view Sized) { need(value.size()); }";

    assert_eq!(errors(declarations), []);
}

#[test]
fn a_default_body_relies_on_the_requirements_unless_they_run_it() {
    let declarations = "trait Plain requires(self.length() > 0) {
            const func length() -> usize executes(pure, total);
            func use_length() { need(self.length()); }
        }
        trait Circular requires(self.length() > 0) {
            const func length() -> usize executes(pure, total) { return self.other(); }
            const func other() -> usize executes(pure, total) { need(self.length()); return 1; }
        }";

    let errors = errors(declarations);

    assert!(
        errors.contains(&(DiagnosticKind::CheckingRequirementNotProven, 7)),
        "{errors:?}"
    );

    assert!(errors.iter().all(|(_, line)| *line > 4), "{errors:?}");
}

#[test]
fn a_function_that_a_requirement_calls_cannot_run_code_that_relies_on_it() {
    let implementation = |helper: &str, call: &str| {
        format!(
            "trait Tall requires(self.height() > 0) {{
                const func height() -> usize executes(pure, total);
                const func twice() -> usize ensures(result == 2) executes(pure, total) {{ need(self.height()); return 2; }}
            }}
            {helper}
            struct Loop {{}}
            impl LoopTall = Loop(Tall) {{
                const func height() -> usize ensures(result == 2) executes(pure, total) {{ return {call}; }}
            }}"
        )
    };

    let through_generic = "const func helper<T>(pos value: &T) -> usize
            with(T: Tall) ensures(result == 2) executes(pure, total) { need(value.height()); return 2; }";

    let through_view = "const func helper(pos value: &view Tall) -> usize
            ensures(result == 2) executes(pure, total) { need(value.height()); return 2; }";

    for (helper, call) in [
        ("", "self.twice()"),
        (through_generic, "helper(&self)"),
        (through_view, "helper(&self)"),
    ] {
        let errors = errors(&implementation(helper, call));

        assert!(
            matches!(errors.as_slice(), [(DiagnosticKind::CheckingExecutionGuaranteeNotProven, _)]),
            "{call}: {errors:?}"
        );
    }
}

/// The message names the types that the implementation has to write, not `Rhs`, `Self` or `Item` of the trait.
#[test]
fn a_wrong_member_type_names_the_types_of_the_implementation() {
    const SOURCE: &str = r#"
        module app;

        trait Combine<Rhs>
        {
            type Item;

            func combine(pos rhs: &Rhs) -> Item;
            func keep() -> Self;
            func count() -> i32;
        }

        @parts(Copyable)
        struct Vector { x: i32; }
    "#;

    for (combine, keep, count, required, provided) in [
        (
            "pos rhs: Vector) -> i64 { return 1; }",
            "Vector",
            "i32",
            "&app.Vector",
            "app.Vector",
        ),
        ("pos rhs: &Vector) -> u8 { return 1; }", "Vector", "i32", "i64", "u8"),
        (
            "pos rhs: &Vector) -> i64 { return 1; }",
            "&Vector",
            "i32",
            "app.Vector",
            "&app.Vector",
        ),
        ("pos rhs: &Vector) -> i64 { return 1; }", "Vector", "&i32", "i32", "&i32"),
    ] {
        let application = compilation(&format!(
            r#"{SOURCE}
            impl Vector(Combine<Vector>)
            {{
                type Item = i64;

                func combine({combine}
                func keep() -> {keep} {{ return self; }}
                func count() -> {count} {{ return self.x; }}
            }}
            "#
        ));

        let messages = application
            .check_diagnostics()
            .errors()
            .filter(|error| error.kind() == DiagnosticKind::CheckingIncompatibleTraitFulfillment)
            .map(|error| bray_messages::DiagnosticRenderer::english().render(error).message().to_owned())
            .collect::<Vec<_>>();

        let [message] = messages.as_slice() else {
            panic!("expected one wrong member: {messages:?}");
        };

        assert!(
            message.contains(&format!("{provided}, but the trait requires {required}")),
            "{message}"
        );
    }
}

#[test]
fn an_implementation_can_repeat_a_requirement_about_its_own_type() {
    let declarations = "const func good<T>(pos value: &T) -> bool executes(pure, total) { return true; }
        const func fits<Target, Source>(pos value: &Source) -> bool executes(pure, total) { return true; }
        trait Cut {
            func whole() requires(good<Self>(&self));
            func into<Target>() requires(fits<Target, Self>(&self));
        }
        struct A { count: usize; }
        struct B { count: usize; }
        impl ACut = A(Cut) {
            func whole() requires(good<A>(&self)) {}
            func into<Target>() requires(fits<Target, A>(&self)) {}
        }
        impl BCut = B(Cut) {
            func whole() requires(good<Self>(&self)) {}
            func into<Goal>() requires(fits<Goal, Self>(&self)) {}
        }";

    assert_eq!(errors(declarations), []);
}

#[test]
fn a_requirement_about_self_holds_for_the_implementing_type_in_bodies_and_calls() {
    let declarations = "const func fits<Target, Source>(pos value: Source) -> bool with(Source: Copyable) executes(pure, total) { return true; }
        func cut<Target, Source>(pos value: Source) -> Target
            with(Source: Copyable) requires(fits<Target, Source>(value)) { panic(\"\"); }
        trait Cut with(Self: Copyable) {
            func into<Target>() -> Target requires(fits<Target, Self>(self));
        }
        impl NumberCut = T(Cut) with(T: Copyable, integer<T>()) {
            func into<Target>() -> Target { return cut<Target, T>(self); }
        }
        func through_type(pos value: i64) -> u8 requires(fits<u8, i64>(value)) { return value.into<u8>(); }
        func through_parameter<T>(pos value: T) -> u8 with(T: Copyable, T: Cut) requires(fits<u8, T>(value)) {
            return value.into<u8>();
        }";

    assert_eq!(errors(declarations), []);
}

#[test]
fn a_type_parameter_has_the_methods_of_an_implementation_that_its_constraints_allow() {
    let source = |constraints: &str| {
        format!(
            "trait Named {{ func number() -> usize; }}
            impl AnyNamed = T(Named) with(T: Copyable, integer<T>()) {{ func number() -> usize {{ return 7; }} }}
            func through_value<T>(pos value: T) -> usize with({constraints}) {{ return value.number(); }}
            func through_borrow<T>(pos value: &T) -> usize with({constraints}) {{ return value.number(); }}"
        )
    };

    assert_eq!(errors(&source("T: Copyable, integer<T>()")), []);

    let missing = errors(&source("T: Copyable"));

    assert_eq!(missing.iter().map(|(_, line)| *line).collect::<Vec<_>>(), [3, 4], "{missing:?}");
}

#[test]
fn an_implementation_can_repeat_a_predicate_about_its_own_members() {
    let declarations = |member: &str| {
        format!(
            "trait Cut {{ type Item; const LIMIT: i32; func cut<T>() with(Self.LIMIT > 0, T == Item); }}
            trait Fixed {{ const SIZE: i32; }}
            struct Note {{}}
            struct Pile<T> {{ value: T; }}
            {member}"
        )
    };

    for (member, valid) in [
        (
            "impl Note(Cut) { type Item = u8; const LIMIT: i32 = 2; func cut<T>() with(Note(Cut).LIMIT > 0, T == u8) {} }",
            true,
        ),
        (
            "impl Note(Cut) { type Item = u8; const LIMIT: i32 = 2; func cut<T>() with(LIMIT > 0, T == Note(Cut).Item) {} }",
            true,
        ),
        (
            "impl Note(Cut) { type Item = u8; const LIMIT: i32 = 2; func cut<T>() with(LIMIT > 2, T == u8) {} }",
            false,
        ),
        (
            "impl Note(Cut) { type Item = u8; const LIMIT: i32 = 2; func cut<T>() with(LIMIT > 0, T == u16) {} }",
            false,
        ),
        (
            "impl Pile<T>(Cut) with(T: Fixed) {
                type Item = T;
                const LIMIT: i32 = T.SIZE;
                func cut<U>() with(Self(Cut).LIMIT > 0, U == T) {}
            }",
            true,
        ),
        (
            "impl Pile<T>(Cut) with(T: Fixed) {
                type Item = T;
                const LIMIT: i32 = T.SIZE;
                func cut<U>() with(Self(Cut).LIMIT > 1, U == T) {}
            }",
            false,
        ),
    ] {
        let expected = vec![DiagnosticKind::CheckingIncompatibleTraitFulfillment; usize::from(!valid)];

        let found = errors(&declarations(member)).into_iter().map(|(kind, _)| kind);

        assert_eq!(found.collect::<Vec<_>>(), expected, "{member}");
    }

    // Which of two equal types stands for both doesn't depend on the side where it is written.
    let turned = declarations(
        "impl Pile<T>(Cut) with(T: Fixed) {
            type Item = T;
            const LIMIT: i32 = T.SIZE;
            func cut<U>() with(Self(Cut).LIMIT > 0, T == U) {}
        }",
    )
    .replace("T == Item", "Item == T");

    assert_eq!(errors(&turned), []);
}

#[test]
fn equal_type_parameters_leave_a_written_receiver_its_implementation() {
    let declarations = "module app;

trait Cut { const LIMIT: i32; static func limit() -> i32; }
trait Fixed { const SIZE: i32; }

struct Pile<T> { value: T; }

impl Pile<T>(Cut) with(T: Fixed)
{
    const LIMIT: i32 = T.SIZE;
    static func limit() -> i32 { return T.SIZE; }
}
";

    // Either parameter can stand for both, so each use is there for both of them and in both orders.
    for constraints in [
        "A == B, A: Fixed",
        "A == B, B: Fixed",
        "B == A, A: Fixed",
        "B == A, B: Fixed",
    ] {
        for receiver in ["A", "B"] {
            for body in [
                format!("return Pile<{receiver}>(Cut).LIMIT;"),
                format!("return Pile<{receiver}>(Cut).limit();"),
                format!("return {receiver}(Fixed).SIZE;"),
                format!("return {receiver}.SIZE;"),
            ] {
                let source = format!("{declarations}\nfunc read<A, B>() -> i32 with({constraints}) {{ {body} }}\n");

                let found = compilation(&source);
                let found = found.check_diagnostics().iter().map(|diagnostic| diagnostic.kind());

                assert_eq!(found.collect::<Vec<_>>(), [], "{constraints}: {body}");
            }
        }
    }
}
