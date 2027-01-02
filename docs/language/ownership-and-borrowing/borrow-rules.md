# Borrow rules

A borrow is temporary non-owning access to reached storage.

Borrow expressions are defined in [Borrow expressions](../expressions/borrow-expressions.md).

Borrow type forms are defined in [Borrow type forms](../types/type-forms.md#borrow-type-forms).

A shared borrow allows observation.

A mutable borrow grants temporary exclusive mutation authority over the reached storage.

Borrowing an access path requires the reached storage to be initialized and reachable.

A shared borrow requires an access path that can be observed.

A mutable borrow requires mutation authority over the reached storage and borrow compatibility for the duration of the
borrow. The following rules define borrow compatibility.

Borrow compatibility is based on reached storage, not only on the spelling of the access path.

Multiple shared borrows of the same storage can coexist when each has valid observation authority and dependencies.

A mutable borrow of reached storage is incompatible with any other active borrow or operation that observes, mutates,
moves, destroys, finalizes, reinitializes, or changes that reached storage, except through a valid reborrow derived from
the mutable borrow.

Borrowing suspends movement, destruction, mutation, variant replacement, reinitialization, finalization, or other
incompatible operations on the reached storage for the duration of the borrow.

A borrow is **active** from the point where it's created until its last use on each control-flow path from that point.
A use is an operation on the borrow value or on any value whose dependency contract includes the borrow. Calls,
returns, stores, moves, and cleanup that observes such a value are uses. On a path where no later use follows, the
borrow is no longer active, even when another path still uses it. A borrow that is possibly active at a point restricts
operations there.

```bray
func first_or_clear(pos items: &mut Items) -> (&mut Item)?
    borrows(items)
{
    let first = items.first_mut();

    if first matches ?_
    {
        return first;
    }

    items.clear();

    return none;
}
```

This function is accepted. The borrow in `first` is returned on one path. On the other path its last use is the
`matches` test, so it is no longer active when `items.clear()` runs.

Two active borrows are compatible when both permit shared observation of their reached storage, or their reached storage
is [disjoint](storage-and-access-paths.md#disjoint-storage). Each borrow must independently have the authority,
initialized storage, and live dependencies required by its mode. A shared borrow does not grant mutation authority, and
two mutable borrows cannot overlap except through the reborrow rules above.

Disjoint field projections, tuple element projections, active payload projections, indexed element projections, and
slice ranges can be borrowed independently when the reached storage is
[disjoint](storage-and-access-paths.md#disjoint-storage).

Otherwise, the borrow access paths are treated as conflicting.

Borrow values are created only by language constructs that establish borrow capability.

These include borrow expressions, borrow-typed parameter passing, receiver calls, pattern borrow modes, and projection
through built-in type forms.

A shared borrow of product-static storage depends on the exact owning product and static instance. It can outlive the
function that formed it when the destination preserves that product dependency.

A shared borrow of thread-local static storage additionally depends on the exact native-thread attachment. It can't
leave the body that creates it, like a borrow of a local variable.

Static declaration paths provide no direct mutable-borrow capability. A mutable borrow of interior state can be produced
only through a valid scoped capability and remains dependent on that capability as well as the static roots.

## Borrows of constant values

A shared borrow of a **constant value** lasts as long as the program. It depends on no scope, so a callable can return
it, store it, or give it to another task.

An expression is a constant value when it is formed only from these parts:

- literals,
- names of constants, const parameters, constant-valued trait members, and target properties,
- tuple, array, nullable, product, and union variant construction,
- operators and conversions whose selected operation is built-in, when no operand depends on a generic parameter,
- field access, tuple projection, and array element access over such an expression.

The value has no finalizer or destructor and holds no borrow. An expression whose evaluation fails, such as `1 / 0`, is
not a constant value. Neither is a call, even of a const callable.

```bray
const POWERS: [u64; 4] = [1, 10, 100, 1000];

func greeting() -> &string
{
    return &"hello";
}

func first_primes() -> &[u64]
{
    return &[2 as u64, 3, 5][..];
}

func power(pos exponent: usize) -> &u64
{
    return &POWERS[exponent];
}
```

The rule covers every shared borrow that reaches a constant value or a part of it: a borrow expression, the borrow that
a method takes of its receiver, and the borrow that an operator takes of its operand. The index or range that selects
the part does not have to be constant.

The storage of a constant value cannot change. A mutable borrow such as `&mut 5` therefore reaches new storage that ends
with its scope, like the storage of any other new value.

Two borrows of equal constant values can reach the same storage or different storage.

## Disjoint and overlapping borrows example

Example: assume `pair` has type `&mut Pair`, where `Pair` has distinct mutable `i32` fields `left` and `right`.
The ordinary helper `use_both(pos first: &mut i32, second: &mut i32)` retains both borrows for its call.
The following are alternative body fragments.

This call is accepted because its borrows reach disjoint fields:

```bray
use_both(&mut pair.left, second = &mut pair.right);
```

This call is rejected because both exclusive borrows reach the same field and must be live during the call:

```bray
use_both(&mut pair.left, second = &mut pair.left); // rejected
```

Distinct argument positions do not make storage disjoint. The
[storage and access path rules](storage-and-access-paths.md) identify the reached fields.

## Navigation

- [Language index](../index.md)
- [Ownership and borrowing index](../ownership-and-borrowing.md)
- Previous: [Moves, copies, and consumption](moves-copies-and-consumption.md)
- Next: [Reborrowing and borrow values](reborrowing-and-borrow-values.md)
