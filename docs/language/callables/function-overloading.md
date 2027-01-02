# Function overloading

Function overloading is explicit.

Same-name function declarations do not automatically form an overload set.

An overload declaration introduces a shared call name over separately named callable declarations.

```bray
func parse_text(pos text: string, radix: i32 = 10) -> i64
{
    ...
}

func parse_bytes(pos content: &[u8], radix: i32 = 10) -> i64
{
    ...
}

overload parse =
{
    parse_text,
    parse_bytes,
}
```

The overload name is the shared call surface.

Each overload arm keeps its own declaration name.

The separately named arm can still be referenced and called directly.

```bray
let value = parse_text(input);
```

Direct calls to an arm use that arm's ordinary callable rules.

Calls through the overload name use overload selection.

```bray
let value = parse(input);
```

Of the call's arguments, overload selection uses only those explicitly supplied by the caller. It also applies receiver
rules, explicit generic substitution and static constraints, and target availability where those categories are present.

A call can leave out a parameter that has a [default](../expressions/defaulted-arguments.md) in the arm. The type and the
value of the default do not participate in the selection, and an arm is not preferred because it uses fewer defaults.

After a single overload arm has been selected, the call is checked as a call to that selected arm.

Result type does not participate in overload selection.

Expected type does not participate in overload selection.

Overload resolution does not rank candidates.

A call through an overload name must resolve to exactly one overload arm.

If no overload arm matches, the call is rejected.

If more than one overload arm matches, the call is rejected as ambiguous.

An overload declaration is rejected when a call could match two of its arms. Two arms that accept the same arguments are
still allowed when a static constraint of one of them never holds for these arguments. An arm for a `T` with
`with(integer<T>())` and an arm for a structure around `T` are such a pair.

Two arms are also allowed when they state type equalities that never hold together. No type is a borrow of itself, so
these arms take different sources:

```bray
func append_values<T, I>(pos to: &mut List<T>, pos values: I)
    with(I: Iterable, I(Iterable).Element == T);

func append_copies<T, I>(pos to: &mut List<T>, pos values: I)
    with(T: Copyable, I: Iterable, I(Iterable).Element == &T);
```

In this comparison, an expression with a constant parameter counts as equal to any value of its type. So arms for
`Two<N, N>` and `Two<N, N + 1>` are rejected.

A call that leaves out defaulted parameters counts too. These arms are rejected, because `find(text)` matches both:

```bray
func find_word(pos text: string, skip: usize = 0) -> usize;

func find_line(pos text: string) -> usize;

overload find =
{
    find_word, // rejected
    find_line, // rejected
}
```

For the overload `parse` above, with an `input` of type `string`, both of these calls select `parse_text`:

```bray
parse(input)
parse(input, radix = 16)
```

An overload arm matches a call only when:

- every supplied named argument exists as a parameter of the arm,
- every supplied positional argument corresponds to a `pos` parameter at the same position in the arm,
- no parameter is supplied more than once,
- every parameter of the arm that the call does not supply has a default,
- each supplied argument meets [argument type matching](../expressions/arguments.md#argument-type-matching) for the
  corresponding parameter type,
- every generic argument that the call writes forms a valid substitution, and its ordinary arguments
  [decide](generic-functions.md#generic-arguments-that-a-call-leaves-out) the ones that it leaves out,
- the arm's static generic constraints are satisfied,
- the arm is available for the selected target profile.

Argument ownership availability, borrow availability, mutation authority, dependency contracts, effects, capabilities,
trusted obligations, `requires(...)` conditions, postconditions, expected result type, and result type do not make an
overload arm match.

After exactly one arm is selected, ordinary call checking validates all of those requirements for the selected arm. If
that call is invalid, the call is rejected. Resolution does not fall back to another overload arm.

The receiver of a method is supplied by method-call syntax and is not a named argument.

For method overloads, [receiver matching](../expressions/method-call-expressions.md#receiver-matching) participates in
overload selection.

Declarations from other modules or packages participate in overload resolution only through visible overload
declarations and deterministic lookup.

Ambiguous polymorphism is rejected.

## Navigation

- [Language index](../index.md)
- [Callables index](../callables.md)
- Previous: [Callable types and values](callable-types-and-values.md)
- Next: [Generic functions](generic-functions.md)
