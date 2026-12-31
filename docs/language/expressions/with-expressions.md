# With expressions

Syntax follows the [expression roots and precedence structure
grammar](../syntax-grammar.md#expression-roots-and-precedence-structure).

A **with expression** enters scoped lifecycle behavior for a resource and evaluates a body while the scoped capability
is active.

With expressions use `with`.

```bray
try with mut file = try std.fs.File.open(path)
{
    try file.write_all(bytes);
};
```

The inner `try` returns the error of the call that opens the file. The outer `try` returns the error of the `exit` of the
file.

A with expression has the form:

```bray
with pattern = initializer
{
    ...
}
```

The binding side can include a type annotation:

```bray
try with mut file: std.fs.File = try std.fs.File.open(path)
{
    try file.write_all(bytes);
};
```

The binding side is an irrefutable pattern.

```bray
with (file, metadata) = open_with_metadata(path)
{
    ...
}
```

[With lifecycle rules](../lifecycle/with-expressions.md) define initializer evaluation, the scoped capability,
body results, and exit behavior. For example, a value-producing body supplies its result with `yield`.

```bray
let size: u64 = try with mut file = try std.fs.File.open(path)
{
    yield (try file.metadata()).bytes;
};
```

With expression lifecycle selection, scoped capability behavior, exit behavior, failure behavior, async behavior, escape
rules, and checking rules are defined in [With expressions](../lifecycle/with-expressions.md).

## Navigation

- [Language index](../index.md)
- [Expressions index](../expressions.md)
- Previous: [Loop expressions](loop-expressions.md)
- Next:
  [Lambda expressions and anonymous callable expressions](lambda-expressions-and-anonymous-callable-expressions.md)
