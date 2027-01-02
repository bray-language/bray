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
- `@tag(...)`,
- `@track_caller`.

Module directives are defined in [Modules and packages](../modules-and-packages.md).

Callable ABI, linking, symbols, extern-related directives, target directives, and layout directives are defined in
[Targets, layout, ABI, and raw memory](../targets-layout-abi-and-raw-memory.md).

The `@parts(...)` directive is defined [below](#traits-from-the-parts-of-a-type), and so is
[`@track_caller`](#panics-that-name-the-caller).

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

The trait has to define how a type gets it from its parts. Any trait can do that with a
[marked implementation](#marked-implementations). These traits have built-in rules:

- `Copyable`, in [Copy contracts](../types/copy-contracts.md),
- `Equatable`, `Comparable` and its refinement `TotalOrder`, in
  [Structs and unions](../built-ins-and-standard-library/built-in-trait-implementations.md#structs-and-unions).

The directive names a trait without type arguments. The rules of the trait give them. `Equatable<Rhs>`, for example, takes
the type itself as its argument:

```bray
@parts(Equatable)
struct Point
{
    x: i32;
    y: i32;
}

func is_same(pos left: &Point, pos right: &Point) -> bool
{
    return left == right;
}
```

`Point` has the implementation `Point(Equatable<Point>)`. The implementation belongs to the type, so it's there wherever
the type is, without a `using` declaration for it.

The directive can also name a [refinement](../types/traits.md#trait-refinements). The type then gets the refined trait,
and it meets the refinement. Every part has to meet the refinement too:

```bray
@parts(Equatable, TotalOrder)
struct Version
{
    major: u32;
    minor: u32;
}
```

`Version` has the implementation `Version(Comparable<Version>)` and meets `TotalOrder<Version>`, so its `compare` returns
an `Ordering` instead of an `Ordering?`.

Every part has to implement the trait for its own type. All fields count, also those that aren't visible where the type
is used. A type may contain itself, for example behind a `box`. Its parts may then use the implementation that the
directive gives.

In a generic type, the type of a part can depend on a type parameter. The type then has the trait for the type arguments
with which every part has it:

```bray
@parts(Equatable)
struct Holder<T>
{
    value: T;
}
```

`Holder<i32>` implements `Equatable<Holder<i32>>`. `Holder<T>` implements `Equatable<Holder<T>>` where `T: Equatable<T>`
holds.

These are rejected:

- a directive that names no trait,
- a trait that doesn't define how a type gets it from its parts,
- a trait that the directive names more than once, also together with a refinement of it,
- a part whose type can't have the trait,
- an implementation of a trait that the type also gets from its parts.

### Marked implementations

An implementation that starts with `@parts` defines how a type gets a trait from its parts. It applies to the structs and
unions whose `@parts(...)` directive names the trait. It also applies to every tuple type, unless it constructs a value
of the type. The parts of a tuple are its elements. The directive of an implementation has no arguments.

```bray
trait Weighed
{
    func add_to(pos total: &mut u64);
}

impl NumberWeighed = u64(Weighed)
{
    func add_to(pos total: &mut u64)
    {
        total.* = total.* + self;
    }
}

@parts
impl WeighedParts = T(Weighed)
{
    func add_to(pos total: &mut u64)
    {
        for part in parts self
        {
            part.add_to(total);
        }
    }
}

@parts(Weighed)
struct Parcel
{
    content: u64;
    wrapping: u64;
}
```

`Parcel` has the implementation `Parcel(Weighed)`, which adds the weight of `content` and then the weight of `wrapping`.

The subject of a marked implementation is a name that stands for the whole type, such as `T` above. The trait application
can use other names, which each use of the trait decides, and a `with(...)` clause can constrain them.

A [loop over the parts](../expressions/for-expressions.md#loops-over-the-parts-of-a-value) gives each part of a value.
The loop skips which variant a union has. An implementation that depends on it calls
[`core.variant_index`](../types/union-types.md#variant-index-and-name) before the loop.

An implementation that returns a value of the type
[constructs it from its parts](../expressions/struct-construction-expressions.md#constructing-a-value-from-its-parts). That
construction names the type of the value, which a tuple doesn't have. So such an implementation applies to structs and
unions only.

Every part has to implement the trait as the header of the marked implementation says it, where the name of the whole type
stands for the type of the part. The other trait arguments stay the same. So `@parts impl SameParts = T(Same<T>)` needs
`u32(Same<u32>)` for a field of type `u32`. This is all that the body of the loop knows about the type of a part.

Every other constraint of the marked implementation applies to the type as a whole. It also has to hold for a type without
parts.

A trait has at most one marked implementation. Another one overlaps with it, which
[coherence](../types/implementations.md#trait-coherence) forbids. A marked implementation overlaps with no implementation
for a struct or a union, because a type whose directive names the trait can't have another implementation of it. It does
overlap with an implementation for a tuple type, unless it applies to structs and unions only.

An implementation for every type that meets a constraint can cover a struct or a union too. A directive that names the
trait for such a type is rejected, because the type would have two implementations.

Example: the implementation of `std.clone.Cloneable` for every copyable type already covers a type with
`@parts(Copyable)`, so that type can't also name `std.clone.Cloneable`.

A marked implementation of another package has to be
[brought in](../modules-and-packages/using-declarations.md#trait-implementations) like every other implementation. A
directive can name the trait only where its marked implementation participates.

The loop borrows the parts, so a type whose layout is packed can't get a trait from a marked implementation. A type
without a body and a union whose layout has `tag = none` can't either.

#### Names of a type and its parts

A marked implementation that writes a value as text needs names. Two built-in functions of the module `core` give them:

```bray
const func type_name<T>(pos value: &T) -> string?
    executes(pure, total);

const func part_name<T>(pos value: &T, index: u32) -> string?
    executes(pure, total);
```

`type_name` gives the name of a type such as `Version` or `u32`, without its module and its generic arguments. It is
`none` for a type without a name of its own, such as a tuple.

`part_name` gives the name of one part. The `index` is the position of the part in a loop over the parts of the value,
and the first part has the index `0`. The name is `none` for a part that is written without a name, which is the element
of a tuple or a payload field with `pos`. It is also `none` where the value has no part at that index, and for a union
whose layout has `tag = none`.

Internal fields have names like the others, also in the package that only uses the type. Such a name is a text and gives
no access to the field.

A borrow has the names of the value that it reaches. [`core.variant_name`](../types/union-types.md#variant-index-and-name)
gives the name of the active variant of a union.

```bray
using core;

trait Described
{
    func describe(pos lines: &mut Lines);
}

@parts
impl DescribedParts = T(Described)
{
    func describe(pos lines: &mut Lines)
    {
        let mut index: u32 = 0;

        for part in parts self
        {
            if let ?name = core.part_name(&self, index = index)
            {
                lines.add(name);
            }

            part.describe(lines);
            index = index + 1;
        }
    }
}
```

## Panics that name the caller

The `@track_caller` directive stands above a function, a method or a constructor with a body. When the callable raises a
panic, the panic report names the expression that called it instead of the place inside its body:

```bray
@track_caller
func share(pos sacks: u32, pos carts: u32) -> u32
{
    if carts == 0
    {
        panic("sacks can't be shared without a cart");
    }

    return sacks / carts;
}

func load()
{
    // The panic report names this call.
    _ = share(12, 0);
}
```

A callable raises the panics of its own panic expressions, assertions and failed checks, such as an overflow or the
failed requirement of a call in its body. A panic that another callable raises keeps its place, also when it propagates
through a callable with `@track_caller`. When that other callable has the directive too, its panics count as raised by
the callable that calls it. They then name the first caller without the directive.

An operator calls the method that it selects, so the report names the operator expression. When an `async` callable has
the directive, the report names its call if the operand of an `await` expression is that call. Otherwise, the report
names the place inside the body.

The report also names the place inside the body when the call doesn't name the callable itself. This applies to a call
through a callable value or a trait view, and to a call of a trait member where a generic argument decides the
implementation.

The directive only changes the place that a panic report names. It isn't part of the callable's type, and it changes
neither the message of the panic nor how the panic propagates.

It can't stand above a declaration without a body, a trait member, a lifecycle member or a lambda expression. It can't
be combined with `@entrypoint` or `@test`, because no expression calls such a function.

## Navigation

- [Language index](../index.md)
- [Declarations index](../declarations.md)
- Previous: [Visibility and reachability](visibility-and-reachability.md)
- Next: [Modifiers](modifiers.md)
