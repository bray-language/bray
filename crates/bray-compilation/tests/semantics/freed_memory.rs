use bray_diagnostics::DiagnosticKind;

use crate::broken_requirements::located_errors;

const HEADER: &str = r#"
trusted module std.test;

using core.memory;

struct Node
{
    id: u32;

    destruct() {}
}

struct Holder
{
    node: Node;
}

struct Generic<T>
{
    value: T;
}

union Choice
{
    Empty;
    Full(node: Node);
}

struct Token
{
    id: u32;
    tag: (bool, [u8; 4]);
}

union Plain
{
    Empty;
    Full(value: u32);
}

func make() -> Node
{
    return { id = 1 };
}

func other() {}

trusted func typed<T>(pos pointer: DataPointer<u8>) -> DataPointer<T>
    ensures(
        trusted core.memory.valid_write<T>(pointer = result, count = 1),
        trusted core.memory.aligned_for<T>(pointer = result),
    )
    executes(pure, total)
    uses(layout_reinterpret)
{
    return trusted core.memory.reinterpret<T, u8>(pointer);
}

trusted func resolve(pos pointer: DataPointer<u8>, pos count: usize)
    ensures(trusted core.memory.cleanup_resolved(pointer = pointer, count = count))
    executes(pure, total) {}

trusted func fill(pos pointer: DataPointer<u8>)
    requires(trusted core.memory.owned_allocation(pointer = pointer, bytes = 64, align = 8))
    ensures(trusted core.memory.owned_allocation(pointer = pointer, bytes = 64, align = 8))
    uses(raw_memory, unchecked_init)
{
    trusted core.memory.write<Node>(typed<Node>(pointer), make());
}

trusted func separate(pos source: DataPointer<Node>, pos destination: DataPointer<Node>)
    ensures(
        trusted core.memory.valid_read(pointer = source, count = 1),
        trusted core.memory.initialized_range_as<Node>(pointer = source, count = 1),
        trusted core.memory.non_overlapping(left = source, left_count = 1, right = destination, right_count = 1),
    )
    executes(pure, total) {}

trusted func readable(pos pointer: DataPointer<Node>)
    ensures(trusted core.memory.valid_read(pointer = pointer, count = 1))
    executes(pure, total) {}
"#;

const FREE: &str = "core.memory.deallocate(memory, bytes = 64, align = 8)";

/// Returns the errors of a function that allocates 64 bytes, does something with them and frees them.
fn errors_after(inputs: &str, statements: &str) -> Vec<(DiagnosticKind, String)> {
    located_errors(&format!(
        "{HEADER}
        trusted func f({inputs}) uses(manual_alloc, raw_memory, unchecked_init) {{
            let memory = trusted core.memory.allocate(bytes = 64, align = 8);
            let mut plain: u32 = 0;
            trusted core.memory.write<u32>(typed<u32>(memory), plain);
            {statements}
            trusted {FREE};
        }}"
    ))
}

/// Returns the errors of a function that gets a raw allocation.
fn errors_with_owner(function: &str) -> Vec<(DiagnosticKind, String)> {
    located_errors(&format!("{HEADER}{function}"))
}

fn unproven(source: &str) -> [(DiagnosticKind, String); 1] {
    [(DiagnosticKind::CheckingTrustedObligationNotProven, source.to_owned())]
}

#[test]
fn memory_without_a_value_that_needs_cleanup_can_be_freed() {
    let statements = [
        "",
        "other();",
        "trusted core.memory.write<Token>(typed<Token>(memory), { id = 1, tag = (true, [0; 4]) });",
        "trusted core.memory.write<Plain>(typed<Plain>(memory), Plain.Full(value = 1));",
        "trusted core.memory.write<Generic<u32>>(typed<Generic<u32>>(memory), { value = 1 });",
        "trusted core.memory.write<DataPointer<u8>>(typed<DataPointer<u8>>(memory), memory);",
    ];

    for statements in statements {
        assert_eq!(errors_after("", statements), [], "{statements}");
    }
}

#[test]
fn memory_that_holds_a_value_that_needs_cleanup_cannot_be_freed() {
    let cases = [
        ("", "trusted core.memory.write<Node>(typed<Node>(memory), make());"),
        (
            "",
            "trusted core.memory.write<Holder>(typed<Holder>(memory), { node = make() });",
        ),
        (
            "",
            "trusted core.memory.write<Choice>(typed<Choice>(memory), Choice.Full(node = make()));",
        ),
        (
            "nodes: [Node; 2]",
            "trusted core.memory.write<[Node; 2]>(typed<[Node; 2]>(memory), nodes);",
        ),
        ("node: Node?", "trusted core.memory.write<Node?>(typed<Node?>(memory), node);"),
        (
            "node: Generic<Node>",
            "trusted core.memory.write<Generic<Node>>(typed<Generic<Node>>(memory), node);",
        ),
        ("", "trusted fill(memory);"),
        (
            "nodes: DataPointer<Node>",
            "let destination = typed<Node>(memory);
             separate(nodes, destination);
             trusted core.memory.copy<Node>(source = nodes, destination = destination, count = 1);",
        ),
        (
            "is_used: bool",
            "if is_used { trusted core.memory.write<Node>(typed<Node>(memory), make()); }",
        ),
    ];

    for (inputs, statements) in cases {
        assert_eq!(errors_after(inputs, statements), unproven(FREE), "{statements}");
    }
}

#[test]
fn a_generic_value_may_need_cleanup() {
    let source = format!(
        "trusted func f<T>(value: T) uses(manual_alloc, raw_memory, unchecked_init) {{
            let memory = trusted core.memory.allocate(bytes = 64, align = 8);
            trusted core.memory.write<T>(typed<T>(memory), value);
            trusted {FREE};
        }}"
    );

    assert_eq!(errors_with_owner(&source), unproven(FREE));
}

#[test]
fn trusted_code_states_when_the_cleanup_is_resolved() {
    let moved_out = "
        let node = typed<Node>(memory);
        trusted core.memory.write<Node>(node, make());
        readable(node);
        let moved = trusted core.memory.read<Node>(node);";

    assert_eq!(errors_after("", moved_out), unproven(FREE));
    assert_eq!(errors_after("", &format!("{moved_out} resolve(memory, 64);")), []);

    // A statement about less memory, or from before the value was stored, isn't enough.
    assert_eq!(errors_after("", &format!("{moved_out} resolve(memory, 32);")), unproven(FREE));

    assert_eq!(
        errors_after(
            "",
            "resolve(memory, 64); trusted core.memory.write<Node>(typed<Node>(memory), make());"
        ),
        unproven(FREE)
    );
}

#[test]
fn a_value_in_another_allocation_does_not_matter() {
    let other = "
        let second = trusted core.memory.allocate(bytes = 64, align = 8);
        trusted core.memory.write<Node>(typed<Node>(second), make());";

    assert_eq!(errors_after("", other), []);
}

#[test]
fn a_raw_allocation_never_frees_a_value_that_needs_cleanup() {
    let written = "core.memory.write<Node>(typed<Node>(allocation.pointer.address), make())";
    let write = format!("trusted {written};");

    let freed = format!(
        "trusted func f(allocation: core.memory.RawAllocation) uses(raw_memory, unchecked_init) {{
            {write}
            _ = allocation;
        }}"
    );

    assert_eq!(errors_with_owner(&freed), unproven(written));

    let dropped = format!("{{ {write} }}");

    let function =
        format!("trusted func f(allocation: core.memory.RawAllocation) uses(raw_memory, unchecked_init) {dropped}");

    assert_eq!(errors_with_owner(&function), unproven(written));

    let resolved = format!(
        "trusted func f(allocation: core.memory.RawAllocation) uses(raw_memory, unchecked_init) {{
            {write}
            resolve(allocation.pointer.address, allocation.bytes);
            _ = allocation;
        }}"
    );

    assert_eq!(errors_with_owner(&resolved), []);

    let plain = "trusted func f(allocation: core.memory.RawAllocation)
        uses(raw_memory, unchecked_init)
    {
        trusted core.memory.write<u32>(typed<u32>(allocation.pointer.address), 1);
        _ = allocation;
    }";

    assert_eq!(errors_with_owner(plain), []);
}

const BLOCK: &str = "struct Block { memory: core.memory.RawAllocation; count: u32; }";

/// Returns the errors of a function that stores values which own raw allocations.
fn errors_storing_owners(inputs: &str, statements: &str) -> Vec<(DiagnosticKind, String)> {
    located_errors(&format!(
        "{HEADER}{BLOCK}trusted func f({inputs}) uses(raw_memory, unchecked_init) {{ {statements} }}"
    ))
}

#[test]
fn a_raw_allocation_never_lies_in_its_own_memory() {
    let cases = [
        (
            "memory: core.memory.RawAllocation",
            "let pointer = typed<core.memory.RawAllocation>(memory.pointer.address);",
            "core.memory.write<core.memory.RawAllocation>(pointer, memory)",
        ),
        (
            "memory: core.memory.RawAllocation",
            "let pointer = typed<Block>(memory.pointer.address); let block: Block = { memory = memory, count = 1 };",
            "core.memory.write<Block>(pointer, block)",
        ),
        (
            "block: Block",
            "let pointer = typed<Block>(block.memory.pointer.address);",
            "core.memory.write<Block>(pointer, block)",
        ),
    ];

    for (inputs, before, write) in cases {
        let statements = format!("{before} trusted {write};");

        assert_eq!(errors_storing_owners(inputs, &statements), unproven(write), "{statements}");
    }
}

#[test]
fn a_raw_allocation_can_lie_in_other_memory() {
    let cases = [
        (
            "memory: core.memory.RawAllocation, other: core.memory.RawAllocation",
            "let pointer = typed<core.memory.RawAllocation>(other.pointer.address);
            trusted core.memory.write<core.memory.RawAllocation>(pointer, memory);
            resolve(other.pointer.address, other.bytes);",
        ),
        (
            "memory: core.memory.RawAllocation, pointer: DataPointer<u8>",
            "trusted core.memory.write<core.memory.RawAllocation>(typed<core.memory.RawAllocation>(pointer), memory);",
        ),
        (
            "memory: core.memory.RawAllocation",
            "trusted core.memory.write<u32>(typed<u32>(memory.pointer.address), 1);",
        ),
    ];

    for (inputs, statements) in cases {
        assert_eq!(errors_storing_owners(inputs, statements), [], "{statements}");
    }
}

#[test]
fn the_end_of_one_owner_leaves_the_memory_of_the_others() {
    let source = r#"
        module std.test;

        using core.memory;

        struct Pair
        {
            first: core.memory.RawAllocation;
            second: core.memory.RawAllocation;
        }

        const LAYOUT: core.memory.MemoryLayout = { bytes = 8, align = 8 };

        func look(pos allocation: &core.memory.RawAllocation)
        {
        }

        func pass(pos allocation: core.memory.RawAllocation) -> core.memory.RawAllocation
        {
            return allocation;
        }

        func pair() -> Pair
        {
            return { first = LAYOUT.allocate(), second = LAYOUT.allocate() };
        }

        func two_results()
        {
            let kept = pass(LAYOUT.allocate());
            let ended = pass(LAYOUT.allocate());

            _ = ended;
            look(&kept);
        }

        func two_inputs(pos kept: core.memory.RawAllocation, pos ended: core.memory.RawAllocation)
        {
            _ = ended;
            look(&kept);
        }

        func a_result_and_an_input(pos given: core.memory.RawAllocation)
        {
            let made = LAYOUT.allocate();

            _ = given;
            look(&made);
        }

        func a_lent_value(pos lent: &core.memory.RawAllocation)
        {
            let made = LAYOUT.allocate();

            _ = made;
            look(lent);
        }

        func two_parts(pos pair: Pair)
        {
            let (kept, ended) = (pair.first, pair.second);

            _ = ended;
            look(&kept);
        }

        func a_part_of_a_result()
        {
            let both = pair();
            let made = LAYOUT.allocate();

            _ = made;
            look(&both.first);
        }

        func rounds(pos count: usize)
        {
            let kept = LAYOUT.allocate();
            let mut replaced = LAYOUT.allocate();

            for _ in 0..count
            {
                let inner = LAYOUT.allocate();

                replaced = LAYOUT.allocate();
                look(&inner);
                look(&replaced);
            }

            look(&kept);
            look(&replaced);
        }
    "#;

    assert_eq!(located_errors(source), []);
}

#[test]
fn memory_that_ended_by_hand_stays_ended_for_its_owner() {
    let errors = |statements: &str| {
        let source = format!(
            r#"
        trusted module std.test;

        using core.memory;

        const LAYOUT: core.memory.MemoryLayout = {{ bytes = 8, align = 8 }};

        func look(pos allocation: &core.memory.RawAllocation)
        {{
        }}

        trusted func free(pos pointer: DataPointer<u8>, bytes: usize, align: usize)
            requires(trusted core.memory.owned_allocation(pointer, bytes, align))
            ensures(!trusted core.memory.owned_allocation(pointer, bytes, align))
            executes(pure, total)
        {{
        }}

        trusted func lose(pos pointer: DataPointer<u8>)
            ensures(!trusted core.memory.owned_allocation(pointer, bytes = 8, align = 8))
            executes(pure, total)
        {{
        }}

        func f(pos pointer: DataPointer<u8>)
        {{
            let kept = LAYOUT.allocate();
            let ended = LAYOUT.allocate();

            {statements}
        }}
    "#
        );

        let mut found = located_errors(&source);

        found.dedup();

        found
    };

    let freed = "free(ended.pointer.address, bytes = ended.bytes, align = ended.align)";

    // The end of `ended` needs the memory that is gone.
    assert!(errors(&format!("trusted {freed}; look(&kept);")).starts_with(&unproven(freed)));
    assert!(errors(&format!("trusted {freed}; look(&ended);")).starts_with(&unproven(freed)));

    let after_the_end = "let address = ended.pointer.address; let bytes = ended.bytes; let align = ended.align;
        _ = ended; trusted free(address, bytes = bytes, align = align);";

    assert!(errors(after_the_end).starts_with(&unproven("free(address, bytes = bytes, align = align)")));

    // Nothing says whose memory the pointer leads to.
    assert!(errors("lose(pointer); look(&kept);").starts_with(&unproven("lose(pointer)")));
}
