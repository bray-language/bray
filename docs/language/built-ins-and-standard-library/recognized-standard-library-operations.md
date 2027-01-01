# Recognized standard-library operations

The standard library can provide operations whose contracts are language-defined.

The exact recognized identities are listed by the [conformance catalog](conformance-catalog.md).

`core.convert<Target, Source>(source)` is an ordinary standard-library facade over `CheckedConvertTo<Target>` and is not
recognized.

Every number has the methods `round_to`, `truncate_to` and `saturate_to` of the trait `std.numeric.NumberConversion`.
Every integer also has the methods of the trait `std.numeric.Integer`, which are `wrap_to`, the [integer arithmetic
policies](#integer-arithmetic-policies) and the [integer bit operations](#integer-bit-operations). The methods work
without a `using` declaration. In the rules below, the source is the number that the method is called on.

`source.truncate_to<Target>()` exposes `const`. Integer-to-integer truncation retains the low target bits under the
integer truncation policy. Real-to-integer truncation discards the fractional part toward zero. Its ordinary requirement
accepts exactly finite inputs whose truncated result is representable in the target integer type. This includes negative
fractions that truncate to unsigned zero and fractions that truncate to the minimum signed integer. A call must
establish this requirement, so NaN, infinity and other out-of-domain inputs never reach the conversion.

Conversions targeting a real type require a lossless source-to-target type conversion. Precision-losing real conversions
belong to an explicitly named rounding policy. Boolean, character, complex and aggregate types do not participate.
`std.numeric.supports_truncation<Target, Source>()` reports the supported type domain, and
`std.numeric.in_truncation_domain<Target, Source>(source)` observes the value domain for a supported pair.

`source.saturate_to<Target>()` exposes `const`. The target is an integer type, and the source is an integer or a real
type. It returns the source, without the fraction of a real number, when the target type can hold that value, and
otherwise the minimum or maximum value of the target type that is nearest to it. Positive infinity gives the maximum and
negative infinity the minimum. NaN has no nearest value, so the ordinary requirement rejects it.
`std.numeric.supports_saturation<Target, Source>()` reports the supported type domain, and
`std.numeric.in_saturation_domain<Target, Source>(source)` observes the value domain for a supported pair. It holds for
every integer, and for a real `source` when `source == source`.

`source.wrap_to<Target>()` exposes `const` and has
[`with(integer<Target>())`](../contracts-and-trust/static-constraints.md#integer-types). It returns the source reduced
modulo two to the power of the bit width of the target type, read in the two's complement range of that type. It accepts
every source value.

Ordinary calls, constant evaluation and imported contracts use the same domains. Predicate calls must establish the
selected input requirements. The `const` modifier does not itself confer totality.

`source.round_to<Target>(rule)` exposes `const`. It converts a real number to an integer type, or an integer or a real
number to a real type. A value that the target type holds stays the same. Any other value lies between two neighboring
values of the target type, and `rule` selects one of them. It is a `std.numeric.RoundingRule` and `NearestEven` by
default:

| Rule | Result |
| --- | --- |
| `NearestEven` | The nearer one. When both are equally near, the one whose last binary digit is zero. |
| `TowardZero` | The one nearer to zero. |
| `TowardNegativeInfinity` | The smaller one. |
| `TowardPositiveInfinity` | The larger one. |
| `AwayFromZero` | The one farther from zero. |

For a value beyond the largest finite value of a real target type, the neighbors are that largest value and infinity.
`NearestEven` then gives infinity when the value is at least as far away as the middle between the largest value and the
power of two after it. Infinity and NaN stay infinity and NaN, and a result of zero keeps the sign of the source.

A real target type accepts every source value. An integer target type accepts the real numbers from its minimum to its
maximum, whichever rule is selected. The ordinary requirement rejects other values, NaN and infinity.
`std.numeric.supports_rounding<Target, Source>()` reports the supported type domain, and
`std.numeric.in_rounding_domain<Target, Source>(source)` observes the value domain for a supported pair.

`std.numeric.converts_losslessly<Target, Source>()` returns whether a numeric type has a built-in [plain
conversion](../expressions/conversion-expressions.md) to another one. That holds when the target type has an equal value
for every value of the source type. The answer is `false` when one of the types isn't numeric.

The recognized members of the string API are `string.length()`, `string.is_empty()`, `string.characters()`,
`string.as_bytes()`, and `string.from_utf8(bytes)`. These are ordinary standard-library implementations over the
built-in `string` type. String equality and ordering are [built-in
implementations](built-in-trait-implementations.md#built-in-implementations). The [other text
functions](../core-data-standard-library.md#text-and-characters) are ordinary declarations without a recognized
identity.

Their exact implementation and member identities are recognized, together with the internal primitive declarations that
implement scalar counting, emptiness, scalar access, UTF-8 byte observation, and validated UTF-8 decoding. A
public member is never replaced because of its spelling. The member's ordinary Bray body selects the recognized internal
primitive.

The public character API consists of `char.code_point()`, `char.from_code_point(value)`, `char.to_utf8()`,
`char.is_alphabetic()`, `char.is_numeric()`, and `char.is_whitespace()`. `std.character.Utf8Encoding.as_slice()` returns
a slice of the initialized encoded bytes. Their exact standard-library identities and internal character primitives are
recognized in the same way.

The public integer API consists of `T.parse(text, radix)`, `T.MIN` and `T.MAX` for each integer type `T`. The integer
types with 16 to 128 bits also have `value.to_little_endian_bytes()` and `T.from_little_endian_bytes(bytes)`, which use
the same byte order on every target. Each real type has `T.parse(text)`. The text is a borrowed string or a
`std.string.TextSlice`. These are ordinary standard-library implementations over the built-in types.

The recognized raw-memory operations, layout declarations, allocation owner, and raw-buffer declarations are the exact
`std.memory` declarations listed by the conformance catalog.

The recognized callback-context operation is `std.ffi.callback_state<State>(context)`. It can reconstruct a state borrow
only for the live context parameter of an exported ABI callback entry and never synthesizes a callable capture.

Device-memory helpers are not recognized.

These operations are not syntax.

They are ordinary declarations with ordinary name resolution.

If the relevant standard-library declaration is not visible, the call is rejected by ordinary name resolution.

If a visible declaration is not the recognized standard-library declaration, it is checked as an ordinary call to that
declaration.

## Integer arithmetic policies

These operations give integer arithmetic a result where the operators have an [asserted
requirement](../expressions/unary-and-binary-expressions.md#integer-arithmetic). Each is a method of an integer type
`T`, takes a second operand of the same type, and is `const`, `pure` and `total`.

- `left.wrapping_add(right)`, `left.wrapping_subtract(right)`, and `left.wrapping_multiply(right)` return the exact
  result reduced modulo two to the power of the bit width of `T`, read in the two's complement range of `T`.
- `left.saturating_add(right)`, `left.saturating_subtract(right)`, and `left.saturating_multiply(right)` return the
  exact result when it fits, and otherwise the minimum or maximum value of `T` that is nearest to it.
- `left.checked_add(right)`, `left.checked_subtract(right)`, `left.checked_multiply(right)`,
  `left.checked_divide(right)`, `left.checked_remainder(right)`, `left.checked_shift_left(right)`, and
  `left.checked_shift_right(right)` return a `T?`. It holds the operator's result when the operator's requirement
  holds, and is absent otherwise.

## Integer bit operations

These operations work on the two's complement bits of an integer. Each is a method of an integer type `T`, returns a
`T`, and is `const`, `pure` and `total`.

- `value.count_ones()` returns how many bits are set.
- `value.count_leading_zeros()` and `value.count_trailing_zeros()` return how many zero bits come before the most
  significant set bit and after the least significant one. Both return the bit width for zero.
- `value.rotate_left(count)` and `value.rotate_right(count)` move the bits toward the most and the least significant
  end. A bit that leaves at one end enters at the other. `count` has the type `T` and counts modulo the bit width, so a
  left rotation by -1 is a right rotation by one.
- `value.reverse_bytes()` returns the bytes in the opposite order.

## Navigation

- [Language index](../index.md)
- [Built-in and standard library index](../built-ins-and-standard-library.md)
- Previous: [Standard-library recognition](standard-library-recognition.md)
- Next: [Availability summary](availability-summary.md)
