# Struct construction expressions

Syntax follows the [struct construction bodies grammar](../syntax-grammar.md#struct-construction-bodies).

A **struct construction expression** creates a fully initialized value of a struct type.

A full struct construction expression names the struct type before the construction body.

```bray
let p = Point
{
    x = 1.0,
    y = 2.0,
};
```

An expected-type struct construction expression omits the struct type when the expected type is known.

```bray
let p: Point =
{
    x = 1.0,
    y = 2.0,
};
```

The expected-type form is valid when expression context provides a known struct type.

The full type form is required when the expected type is absent or insufficient for resolution.

The full form of a generic struct states its generic arguments. They can be omitted together when the expected type is
that struct, or a nullable type that contains it. The expected type then provides them.

```bray
let written = Pair<i32, r64>
{
    first = 1,
    second = 2.0
};

let expected: Pair<i32, r64> = Pair
{
    first = 1,
    second = 2.0
};
```

The construction body contains field initializers.

Field initializers are comma-separated.

Trailing commas are allowed.

Field initializers use `=`.

```bray
Point
{
    x = 1.0,
    y = 2.0,
}
```

Each field initializer names a field of the struct.

Field names cannot be omitted.

Field order does not matter.

A construction expression that initializes the same field more than once is rejected.

A construction expression that names a field not declared by the struct is rejected.

Every field without a default must be initialized by the construction expression.

A field with a default can be omitted.

An omitted defaulted field is initialized from its declared default expression.

Field default declaration rules are defined in [Product Types](../types/product-types.md#field-defaults).

A field default is evaluated when the field is omitted during construction.

A supplied field initializer suppresses evaluation of that field's default expression.

A field initializer expression is checked against the declared field type.

The declared field type can provide expected type context to the initializer expression.

Expected field type can guide literal typing, union variant shorthand, nested struct construction shorthand, box
construction shorthand, tuple element typing, array element typing, and conversion checking.

```bray
let shape: Shape =
{
    center =
    {
        x = 0.0,
        y = 0.0,
    },
    kind = Circle(radius = 1.0),
};
```

A struct construction expression is fully initialized when every required field has been initialized and every omitted
defaulted field has been initialized from its default.

Each field has its own initialization state during construction.

If evaluation exits before construction completes, already-initialized field values and temporaries are handled by the
corresponding control-flow, ownership, destruction, and finalization rules.

A struct construction expression produces an owned value of the constructed struct type.

Each supplied initializer value is moved into its field unless the value is copied according to its type's copy contract
or another explicit rule applies.

Each defaulted field value is moved into its field unless the default expression produces a copied value or another
explicit rule applies.

Effects of supplied field initializer expressions are effects of the struct construction expression.

Effects of evaluated default expressions are effects of the struct construction expression.

Finalization obligations created by supplied field initializer expressions or evaluated default expressions become
obligations of the constructed value, local temporaries, or surrounding context according to ownership and lifecycle
rules.

A struct construction expression participates in capability checking.

A field initializer can use only the capabilities available in the construction expression's surrounding context.

A field default can use only the capabilities available to the declaration that defines the default and to the
construction context according to the default-expression rules.

Trusted capabilities used by defaults or field initializers must be permitted by the surrounding trusted declaration or
rejected according to the contract and trust rules.

A struct construction expression can establish conditions at that program point.

Conditions can include the constructed type, full initialization of the constructed value, initialized fields, and
conditions established by field initializer expressions.

Conditions about omitted defaulted fields can be established when the default expression establishes those conditions
and the conditions remain valid after construction.

[Contract and borrow validity](../ownership-and-borrowing/contract-and-borrow-validity.md) defines when changes to the
constructed value or its parts invalidate those conditions.

A struct construction expression creates a new value. Initialization performed by the construction expression is
initialization, not ordinary mutation.

[Construction](../lifecycle/construction.md) defines when the new value acquires observable identity and how
initialization differs from later mutation.

Field mutability controls post-initialization mutation of fields. It does not restrict initialization of fields during
construction.

```bray
struct Counter
{
    mut value: i64;
}

let c: Counter =
{
    value = 0,
};
```

The field `value` is initialized during construction. Its `mut` field declaration controls later mutation through
mutable access paths permitted by [storage and access paths](../ownership-and-borrowing/storage-and-access-paths.md).

[Construction evaluation order](expression-evaluation-order.md#construction-and-scoped-use) defines the ordering of
supplied fields and omitted defaults.

## Constructing a value from its parts

In a member of a [marked implementation](../declarations/directives.md#marked-implementations), the braces after the
type can contain an `each` over `parts self` in place of the field initializers:

```bray
trait Duplicable
{
    func duplicate() -> Self;
}

@parts
impl DuplicableParts = T(Duplicable)
{
    func duplicate() -> T
    {
        return T
        {
            each part in parts self
            {
                yield part.duplicate();
            }
        };
    }
}
```

The expression constructs a value of the type that the implementation is for, whose name is the subject or `Self`. It
has the same shape as `self`: a struct of the same type, or the variant of a union that is active in `self`.

The iteration gives each part of `self` once, as a
[loop over the parts](for-expressions.md#loops-over-the-parts-of-a-value) does. The value that an iteration yields becomes
the part at the same place in the new value, so it has the type of that part. The construction gives internal fields
their values too. It is valid wherever the implementation is, because its code belongs to the type.

Every reachable path from the start of an iteration body to its end, or to a `continue` that targets the iteration, must
pass exactly one `yield` to the construction. A reachable `break` that targets the iteration is rejected. A path that
leaves the construction, such as `return`, `try` or a panic, can pass one or none. A second `yield` is rejected there too,
because no part is left for its value.

The new value exists when the last iteration is complete. If control leaves the construction earlier, the values that
were already yielded are destroyed, the last one first. As for other values, a successful exit needs their types to be
[disposable](../lifecycle/finalization.md). They are when the implementation states `with(disposable<T>())` for its type
`T`.

A tuple has no construction with a type name. So an implementation with such a construction in any of its members is for
structs and unions only, and tuples don't get the trait from it.

A type without parts has no iteration, and the expression constructs its only value. The same holds for a variant without
payload fields.

These are rejected:

- a construction with `each` outside a member of a marked implementation,
- a source other than `parts self`,
- a type other than the one that the implementation is for, or no type before the braces,
- a construction inside the body of a loop over parts.

## Navigation

- [Language index](../index.md)
- [Expressions index](../expressions.md)
- Previous: [General generator iteration expressions](general-generator-iteration-expressions.md)
- Next: [Union variant construction expressions](union-variant-construction-expressions.md)
