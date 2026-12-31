# Directives

A **directive** is a compile-time instruction attached to a source element.

Directive syntax uses `@` followed by the directive name.

```bray
@target(target.atomic.U64)
module counters;

@layout(c)
struct Header
{
    ...
}

@thread_local
static THREAD_STATE: ThreadState = ThreadState.empty();

@entrypoint
func main()
{
    ...
}
```

Argumentless directives omit parentheses.

Directives with arguments use parenthesized directive arguments.

Directive arguments use constant-expression syntax. The `kind = static` argument of `@link(...)` also accepts the
reserved `static` keyword as a selector under the
[directive grammar](../syntax-grammar.md#callable-and-function-directives).

The directive name determines:

- which source elements the directive can attach to,
- whether arguments are required,
- whether positional directive arguments are accepted,
- which named directive arguments are accepted,
- whether the directive can be repeated,
- which semantic rules the directive changes.

Language-defined directives include:

- `@target(...)`,
- `@test`,
- `@entrypoint`,
- `@link(...)`,
- `@symbol(...)`,
- `@abi(...)`,
- `@layout(...)`,
- `@parts(...)`,
- `@thread_local`,
- `@tag(...)`.

Module directives are defined in [Modules and packages](../modules-and-packages.md).

Callable ABI, linking, symbols, extern-related directives, target directives, and layout directives are defined in
[Targets, layout, ABI, and raw memory](../targets-layout-abi-and-raw-memory.md).

The `@parts(...)` directive is defined [below](#traits-from-the-parts-of-a-type).

The thread-local storage directive is defined in [Static storage declarations](static-storage-declarations.md).

Repeated directives, conflicting directives, invalid directive targets, invalid directive arguments, and unsupported
directive combinations are rejected.

## Traits from the parts of a type

The `@parts(...)` directive stands above a `struct` or a `union` and names one or more traits. The type gets each of
them from its parts. The parts of a struct are its fields. The parts of a union are the payload fields of its variants.

```bray
@parts(Copyable)
struct Point
{
    x: r64;
    y: r64;
}
```

A trait in the directive is written like the trait of an implementation. It has to define how a type gets it from its
parts. `Copyable` does, in [Copy contracts](../types/copy-contracts.md).

These are rejected:

- a directive that names no trait,
- a trait that doesn't define how a type gets it from its parts,
- a trait that the directive names more than once.

## Navigation

- [Language index](../index.md)
- [Declarations index](../declarations.md)
- Previous: [Visibility and reachability](visibility-and-reachability.md)
- Next: [Modifiers](modifiers.md)
