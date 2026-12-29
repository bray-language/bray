# Standard-library recognition

Selected standard-library declarations are recognized by stable declaration identity.

Recognized standard-library declarations can have language-defined checking, const eligibility, and contract behavior.
Their implementations always preserve their specified semantics.

Recognition is based on the declaration's identity, not on accidental spelling.

A user-defined declaration named like a standard-library declaration is just a user-defined declaration.

It does not gain standard-library recognition.

A standard-library declaration that wraps a built-in declaration remains an ordinary standard-library declaration unless
an owning language rule explicitly makes it built-in.

Recognition of a standard-library declaration preserves that declaration's specified contract and observable semantics.

Recognition does not let different conforming implementations define different standard-library behavior.

Recognized standard-library declarations are ordinary declarations for name resolution, imports, visibility, overload
declarations, and public API compatibility.

A recognized trait implementation participates in the
[coherence domain](../types/implementations.md#trait-coherence) of every package that depends on the standard library,
without a `using` declaration. A source implementation therefore can't have its exact coherence key. Every trait
implementation that the standard library declares for a scalar type or for `string` is recognized. So are the ones that
print a [template literal](../expressions/literal-expressions.md#template-literals) or make a `string` of it. Those for
the types of its values follow the ordinary rules.

If the relevant standard-library declaration is not visible, a source reference to it is rejected by ordinary name
resolution.

If a visible declaration is not the recognized standard-library declaration, it is checked as an ordinary declaration.

## Navigation

- [Language index](../index.md)
- [Built-in and standard library index](../built-ins-and-standard-library.md)
- Previous: [Standard-library declarations](standard-library-declarations.md)
- Next: [Recognized standard-library operations](recognized-standard-library-operations.md)
