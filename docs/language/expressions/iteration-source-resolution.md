# Iteration source resolution

Iteration-bearing expressions use the built-in `Iterable` and `Iterator` traits defined in [Iteration
traits](../types/implementations.md#iteration-traits).

Iteration-bearing expressions include:

- `for` expressions,
- array generator expressions,
- general generator iteration expressions.

An iteration source is resolved in one of three access modes:

- shared iteration,
- mutable iteration,
- consuming iteration.

The form of an unmarked source selects the mode, and its type has no influence:

- An [access path](../ownership-and-borrowing/storage-and-access-paths.md) selects shared iteration. Something still
  names the source after the iteration.
- Any other expression selects consuming iteration. No access path names its value, so nothing could use the value
  after the iteration.

```bray
for name in names
{
    inspect(name.*);
}

for name in make_names()
{
    take(name);
}
```

Here `names` is a local binding and `make_names()` returns an array of strings. The first loop borrows `names` and binds
a `&string` in each iteration. The second loop consumes the result of the call and binds a `string`.

Shared iteration evaluates the source expression once, creates a shared borrow for the duration of the iteration, and
requires the selected subject to satisfy `Iterable`:

```bray
&SourceType: Iterable
```

The source form marked with `mut` selects mutable iteration.

Mutable iteration evaluates the source expression once, creates a mutable borrow for the duration of the iteration, and
requires mutation authority and [borrow compatibility](../ownership-and-borrowing/borrow-rules.md) for the source access
path:

```bray
&mut SourceType: Iterable
```

The source form marked with `move` selects consuming iteration for every source.

Consuming iteration evaluates the source expression once, moves the resulting value into the iteration cursor, and
requires the source type itself to satisfy `Iterable`:

```bray
SourceType: Iterable
```

An [iterator](../types/implementations.md#iteration-traits) satisfies `Iterable` as its own cursor. Consuming iteration
goes on where the iterator stands:

```bray
let mut words = split_words(text);
let first = words.next();

for word in move words
{
    take(word);
}
```

The loop takes every word after the first one.

For the selected iterable subject `S`, the source element type is:

```bray
S(Iterable).Element
```

The cursor type is:

```bray
S(Iterable).Cursor
```

The selected `Iterable` implementation guarantees that the cursor satisfies `Iterator` and has the same element type.

The selected `Iterable` and `Iterator` contracts define:

- the element type,
- the element access mode,
- the iteration order,
- the cardinality when known,
- whether the iteration is finite,
- ownership and borrowing behavior for each produced element.

For pattern-bearing iteration expressions, the pattern operation mode follows the iteration binding rule in
[Pattern contexts](../patterns/pattern-contexts.md).

After evaluating the source and creating the selected subject, an iteration expression calls `iterate` exactly once
and owns the resulting cursor. It repeatedly calls `next`, producing one element for each non-`none` result. The first
`none` is natural exhaustion.

The selected `iterate` and `next` calls follow ordinary [method-call checking](method-call-expressions.md). Their
contracts constrain the types, ownership transfers, borrows, capabilities, effects, and permitted panic behavior of the
iteration.

On exit, the hidden cursor is destroyed or finalized. For shared and mutable iteration, this also ends the source
borrow.

Iteration order, cardinality conditions, finiteness conditions, element borrowing behavior, and element ownership
behavior come from the selected `Iterable` implementation, the selected `Iterator` implementation, and conditions
established for the source expression.

The built-in [`Range<T>`](range-expressions.md) type provides shared and consuming finite iteration with exact
cardinality when its bounds are known. [Arrays and slices](../types/type-forms.md#array-and-slice-iteration) provide
finite iteration over their elements in index order, with a cardinality equal to their length.

## Navigation

- [Language index](../index.md)
- [Expressions index](../expressions.md)
- Previous: [Range expressions](range-expressions.md)
- Next: [Array generator expressions](array-generator-expressions.md)
