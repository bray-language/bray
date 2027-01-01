//! Checks that the backend sees which work of a program is rare, and that it does common work only once.

use super::support::artifacts::{library_ir, plan_ir};
use super::support::compilation::{
    codegen_compilation, memory_library_identity, memory_library_request, source_request_with_runtime,
    test_product_identity,
};
use crate::{BuildConfiguration, CompilationOptions, SelectedTarget, WorkerBudget};
use bray_codegen::OptimizationLevel;
use bray_symbols::ProductKind;

/// Returns the instructions of each function in backend IR.
fn functions(ir: &str) -> Vec<&str> {
    ir.split("\ndefine ")
        .skip(1)
        .map(|function| function.split_once("\n}").expect("a function definition ends").0)
        .collect()
}

#[test]
#[ignore = "tier:native"]
fn only_the_error_of_a_result_is_a_rare_variant() {
    for (ty, variants, is_rare) in [
        ("Result<u64, u64>", ["Ok", "Error"], true),
        ("Side", ["Left", "Right"], false),
    ] {
        let [first, second] = variants;

        let ir = library_ir(
            &format!(
                "
                module app;

                public union Side
                {{
                    Left(pos value: u64);
                    Right(pos value: u64);
                }}

                public func select(pos given: {ty}) -> u64
                {{
                    return match given
                    {{
                        case {first}(selected) {{ yield selected; }}
                        case {second}(_) {{ yield 0; }}
                    }};
                }}
                "
            ),
            OptimizationLevel::None,
        );

        let decisions = ir.lines().filter(|line| line.contains("br i1 ")).collect::<Vec<_>>();

        assert!(!decisions.is_empty(), "{ty}: {ir}");
        assert_eq!(decisions.iter().any(|line| line.contains("!prof")), is_rare, "{ty}: {ir}");
    }
}

#[test]
#[ignore = "tier:native"]
fn only_a_destructor_that_can_observe_a_cancellation_is_shielded_from_it() {
    let shield = bray_runtime_interface::RuntimeAbiRole::CleanupShieldEnter
        .native_symbol()
        .expect("the cleanup shield has a native symbol");

    // The function behind the field can be any function.
    for (check, is_shielded) in [("check", false), ("self.other", true)] {
        let ir = library_ir(
            &format!(
                "
                module app;

                func check(pos limit: u32)
                {{
                    if limit > 3 {{ panic(\"above the limit\"); }}
                }}

                public struct Checked
                {{
                    limit: u32;
                    other: func(pos limit: u32);

                    destruct()
                    {{
                        {check}(self.limit);
                    }}
                }}

                public func end_checked(pos limit: u32, other: func(pos limit: u32))
                {{
                    let checked: Checked = {{ limit = limit, other = other }};
                }}
                "
            ),
            OptimizationLevel::None,
        );

        let is_shielding = functions(&ir)
            .into_iter()
            .any(|function| function.lines().any(|line| line.contains("call ") && line.contains(shield)));

        assert_eq!(is_shielding, is_shielded, "{check}: {ir}");
    }
}

#[test]
#[ignore = "tier:native"]
fn only_a_box_with_another_storage_policy_lends_its_value_with_a_call() {
    for (policy, calls) in [("Heap", false), ("Inline", true)] {
        let ir = library_ir(
            &format!(
                "
                trusted module app;

                public trait Counter
                {{
                    func total() -> u32;
                }}

                public struct Single
                {{
                    value: u32;
                }}

                impl SingleCounter = Single(Counter)
                {{
                    func total() -> u32 {{ return self.value; }}
                }}

                public struct Inline
                {{
                    mut value: Single;
                }}

                impl Inline(Storage<Single>)
                {{
                    trusted static func create(pos value: Single) -> Self {{ return {{ value = value }}; }}

                    static func borrow(pos storage: &Self) -> &Single executes(pure, total)
                    {{
                        return &storage.value;
                    }}

                    static func borrow_mut(pos storage: &mut Self) -> &mut Single executes(pure, total)
                    {{
                        return &mut storage.value;
                    }}

                    trusted static func release(pos storage: Self) {{}}
                }}

                public func count(pos counter: &(box[{policy}] view Counter)) -> u32
                {{
                    return counter.total();
                }}
                "
            ),
            OptimizationLevel::None,
        );

        assert!(ir.contains("%view.witnesses"), "{policy}: {ir}");
        assert_eq!(ir.contains("%view.hidden"), calls, "{policy}: {ir}");
    }
}

#[test]
#[ignore = "tier:native"]
fn adding_an_element_only_calls_the_growth_with_a_copy_of_the_storage() {
    let buffer = "
        trusted func append(
            pos values: &mut core.memory.RawBuffer<u64>,
        )
        {
            return internal core.memory.reserve_raw_buffer<u64>(
                &mut values.*,
                additional = 1,
                growth = Amortized,
            );
        }
    ";

    let collection = "
        struct Ring<T>
        {
            mut slots: core.memory.RawBuffer<T>;
            mut count: usize = 0;

            trusted mut func move_values()
                uses(manual_alloc)
            {
                let larger: core.memory.RawBuffer<T> = core.memory.RawBuffer<T>.with_capacity(self.count * 2 + 4);

                trusted internal core.memory.raw_buffer_replace<T>(destination = &mut self.slots, source = larger);
            }
        }

        trusted func append(pos ring: &mut Ring<u64>)
        {
            if ring.count == ring.slots.capacity
            {
                ring.move_values();
            }

            ring.count += 1;
        }
    ";

    for source in [buffer, collection] {
        let source = format!("trusted module std.fixture;\n\nusing internal core.memory;\n{source}");

        let (backend, compilation) = codegen_compilation(memory_library_request(&source));

        let plan = compilation
            .native_product_plan(
                memory_library_identity(),
                crate::BuildConfiguration::Development,
                None,
                [],
                None,
            )
            .expect("fixture product must reach native planning");

        let ir = plan_ir(&backend, &plan, OptimizationLevel::None);

        let rare = ir
            .lines()
            .filter(|line| line.starts_with("attributes ") && line.contains(" cold noinline "))
            .filter_map(|line| Some(format!(" {} ", line.split(' ').nth(1)?)))
            .collect::<Vec<_>>();

        // LLVM and the compiler make rare functions of failures too, and give them names with a dot.
        let growths = functions(&ir)
            .into_iter()
            .filter_map(|function| function.lines().next())
            .filter(|header| rare.iter().any(|attributes| header.contains(attributes)))
            .filter_map(|header| Some(header.split_once('@')?.1.split_once('(')?.0))
            .filter(|name| !name.contains('.'))
            .map(|name| format!("@{name}("))
            .collect::<Vec<_>>();

        let appends = functions(&ir)
            .into_iter()
            .filter(|function| function.contains("%memory.storage.lent = alloca"))
            .collect::<Vec<_>>();

        assert!(!appends.is_empty(), "{ir}");

        for append in appends {
            assert!(growths.iter().any(|growth| append.contains(growth)), "{append}");
        }
    }
}

#[test]
#[ignore = "tier:native"]
fn a_short_loop_whose_body_ends_in_several_places_has_no_rounds() {
    let ir = library_ir(
        "
        module app;

        public func smallest(pos values: &[u64; 4], pos skipped: usize) -> u64
        {
            let mut best: u64 = 1000;

            for position in 0 as usize..4
            {
                if position == skipped { continue; }

                if values[position] < best { best = values[position]; }
            }

            return best;
        }
        ",
        OptimizationLevel::Full,
    );

    // Each round reads its own element.
    assert!(ir.matches("= load i64, ptr %").count() >= 4, "{ir}");
}

#[test]
#[ignore = "tier:native"]
fn a_loop_over_borrowed_elements_does_not_check_them_for_null() {
    let ir = library_ir(
        "
        module app;

        public func combined(pos numbers: &(&[u64]), pos counts: func(pos number: u64) -> bool) -> u64
        {
            let mut cursor = numbers.*.iterate();
            let mut combination: u64 = 0;

            while let ?number = cursor.next()
            {
                if counts(number.*) { combination = combination ^ number.*; }
            }

            return combination;
        }
        ",
        OptimizationLevel::Full,
    );

    // A null element would mean that the cursor is exhausted, but its position already tells that.
    assert!(ir.contains("xor i64"), "{ir}");
    assert!(!ir.contains("ptr null") && !ir.contains(", null"), "{ir}");
}

#[test]
#[ignore = "tier:native"]
fn a_found_element_is_not_checked_for_null() {
    let ir = library_ir(
        "
        module app;

        public func combined(pos numbers: &[u64; 100], pos positions: &[usize; 50]) -> u64
        {
            let mut combination: u64 = 0;

            for position in positions.*
            {
                let mut found: (&u64)? = none;

                if position.* < 100 { found = &numbers.*[position.*]; }

                if let ?number = found { combination = combination ^ number.*; }
            }

            return combination;
        }
        ",
        OptimizationLevel::Full,
    );

    assert!(ir.contains("xor i64"), "{ir}");
    assert!(!ir.contains("ptr null") && !ir.contains(", null"), "{ir}");
}

#[test]
#[ignore = "tier:native"]
fn a_generic_function_waits_in_the_frame_of_its_caller() {
    // The caller owns a task while it waits. The frames stay apart only if the callee owns one as well.
    // A future that several expressions pass on is still the one that the caller awaits.
    for (element, awaited, frames) in [
        ("u64", "trusted keep<u64>(7, wait)", 2),
        ("u64", "trusted internal keep<u64>(7, wait)", 2),
        ("Task<u64>", "trusted keep<Task<u64>>(count().start(), wait)", 3),
    ] {
        let (backend, compilation) = codegen_compilation(source_request_with_runtime(
            &[&format!(
                "
                trusted module app;

                callable Wait = async func();

                public trusted predicate ready(wait: &Wait);

                async func count() -> u64
                {{
                    return 3;
                }}

                trusted async func keep<T>(pos value: T, pos wait: Wait) -> T?
                    requires(trusted ready(&wait))
                {{
                    let kept: T? = value;

                    await wait();

                    return kept;
                }}

                public async func run(pos wait: Wait)
                    requires(trusted ready(&wait))
                {{
                    let own: Task<u64> = count().start();
                    let kept: ({element})? = await {awaited};
                }}
                "
            )],
            CompilationOptions::new(WorkerBudget::serial(), ProductKind::Library, SelectedTarget::baseline()),
        ));

        let plan = compilation
            .native_product_plan(test_product_identity(), BuildConfiguration::Release, None, [], None)
            .expect("the library reaches native lowering");

        let ir = plan_ir(&backend, &plan, OptimizationLevel::None);

        let resumed = functions(&ir)
            .into_iter()
            .filter(|function| function.lines().next().is_some_and(|line| line.contains("@bray_resume_")));

        assert_eq!(resumed.count(), frames, "{awaited}: {ir}");
    }
}
