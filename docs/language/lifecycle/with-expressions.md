# With expressions

A `with` expression enters scoped lifecycle behavior for a resource and evaluates a body while the scoped capability is
active.

Expression syntax is defined in [With expressions](../expressions/with-expressions.md).

The initializer must produce a resource value or access path whose type has an applicable `enter` lifecycle declaration.
The binding's type annotation, when present, applies to the resulting scoped capability and does not select the `enter`
declaration. Pattern bindings are visible only inside the `with` body.

At execution, the initializer is evaluated once. The selected `enter` creates the capability matched by the pattern,
then the block body executes. In value-producing context, the body is a single-yield region. Its produced value is held
as the pending `with` expression result until scope exit completes.

The matching `exit` lifecycle declaration runs on every path leaving the `with` body.

The `exit` lifecycle declaration runs for:

- normal completion,
- `yield`,
- `return`,
- `break`,
- `continue`,
- nullable propagation,
- result propagation,
- run-result propagation,
- panic propagation,
- cancellation,
- any other control-flow exit from the body.

The values that belong to the body end first, in the ordinary order of a scope exit. Then `exit` runs, and the scoped
capability ends last. This order is the same on every path. A failure at the end of a value of the body doesn't keep
`exit` from running.

So a value of the body can borrow from the capability, and an `exit` can take the capability and end it itself. A
program can observe the order. A lock that `exit` releases, for example, is held until the values of the body have
ended.

After exit completes, the original body result or control-flow outcome continues.

When the body completes normally or yields its value, an error that `exit` returns contributes to the `with`
expression's failure contract.

If `exit` can return an error, the body can't leave the `with` expression in any other way on a [successful
exit](finalization.md). That includes `return`, `break`, `continue`, and the propagation of `none`. The body has to yield
its value, and the code after the expression can leave with it. An `exit` can't return an error when it promises
`ensures(result matches Ok(_))`.

On a failing exit, the original outcome continues, and an error that `exit` returns is
[reported](../async-and-concurrency/cancellation.md#cleanup-reports) at once.

```bray
let size: Result<usize, std.io.IoError> = with mut file = try std.fs.File.open(&path)
{
    yield (try file.read_all()).length();
};
```

If `enter` does not complete successfully, the pattern is not matched, the `with` body is not evaluated, and `exit` does
not run.

The scoped bindings, borrows from them, and capabilities derived from them cannot escape the `with` body unless the
selected `exit` contract explicitly transfers that obligation. A mutable borrow that a scoped binding holds, and every
borrow made through it, stay in the body as well.

A shared borrow that a scoped binding holds is a copyable value, so a copy of it can leave the body. It stays a borrow of
the storage that it reaches, with every restriction that the borrow puts on that storage.

Checking the selected entry, body, and exit enforces their ownership, borrowing, mutation-authority, initialization,
capability, and effect requirements. The expression retains their task, destruction, and finalization obligations under
[scoped use](scoped-use.md). Conditions about scoped bindings remain subject to
[dependency invalidation](../contracts-and-trust/contract-reasoning.md) when those bindings or capabilities end.

## Scoped borrow escape example

Example: this resource has a guard that owns a byte:

```bray
struct ByteGuard
{
    value: u8;
}

struct Resource
{
    enter() -> ByteGuard
    {
        return
        {
            value = 1,
        };
    }

    exit(pos guard: ByteGuard) {}
}
```

Copying the byte out is accepted:

```bray
func copy(pos resource: Resource)
{
    let value: u8 = with guard = resource
    {
        yield guard.value;
    };
}
```

Returning a borrow of the guard's field is rejected:

```bray
func escape(pos resource: Resource)
{
    let value: &u8 = with guard = resource
    {
        yield &guard.value; // rejected
    };
}
```

Returning a shared borrow that the guard holds is accepted. Here `resource` is a `Shelf`, and its guard borrows the
shelf's item:

```bray
struct ItemGuard
{
    item: &Item;
}

struct Shelf
{
    item: Item;

    enter() -> ItemGuard
    {
        return
        {
            item = &self.item
        };
    }

    exit(pos guard: ItemGuard) {}
}
```

```bray
let item: &Item = with guard = resource
{
    yield guard.item;
};
```

The guard ends before the expression's continuation. The copied byte has its own value, and the copied borrow reaches
the shelf, which is still there. A borrow of the guard's own field would depend on storage that has ended. [Scope exits
and ownership boundaries](../ownership-and-borrowing/scope-exits-and-ownership-boundaries.md) require the destination to
preserve that dependency.

## Navigation

- [Language index](../index.md)
- [Lifecycle index](../lifecycle.md)
- Previous: [Scoped use](scoped-use.md)
- Next: [Partial values and replacement](partial-values-and-replacement.md)
