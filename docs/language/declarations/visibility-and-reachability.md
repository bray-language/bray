# Visibility and reachability

Declarations are public by default when their declaration context supports visibility.

The visibility modifiers are:

- `public`,
- `internal`.

`public` is optional because it is the default.

An internal declaration is accessible within its defining package. Access from a consuming package requires explicit
internal-use acknowledgement. The same rule applies to an internal module and declarations reached through it.
Cross-module references still require a matching `using` declaration, including within the defining package.

```bray
using internal parser.details;

let state = internal parser.details.create_state();
```

Internal-use acknowledgement is lexical.

It applies to the acknowledged path and does not silently grant access to unrelated internal declarations.

Acknowledgement does not propagate through re-exports.

## Internal declarations of trusted modules

Trusted code relies on what its module keeps internal. Only a [trusted
module](../modules-and-packages/trusted-modules.md) can use an internal declaration of a trusted module that belongs to
another package. The use needs its acknowledgement as well. In this example, `storage.arena` is a trusted module:

```bray
trusted module application;

using storage.arena;

func used_bytes(pos arena: &storage.arena.Arena) -> usize
{
    return internal arena.used;
}
```

The module that declares the target decides, whichever path reaches it:

- Everything in an internal trusted module counts, and so does the module itself.
- A member of an internal type counts when the type or the member belongs to a trusted module.
- A re-export keeps the declaring module.
- A `using internal` declaration that brings in an internal [trait
  implementation](../modules-and-packages/using-declarations.md#trait-implementations) of a trusted module uses it.

Generated code, such as the calls behind a template or an implementation from the parts of a type, is no use. It has the
access of the module that declares it.

## Reachability

Module visibility rules are defined in [Module visibility](../modules-and-packages/module-visibility.md).

Function visibility rules are defined in [Visibility and paths](../callables/visibility-and-paths.md).

Type visibility rules are defined in [Type declarations](../types/type-declarations.md).

Trait visibility rules are defined in [Traits](../types/traits.md#trait-visibility).

Static visibility controls whether the declaration and its open instance template are reachable. Reaching one static
declaration through more than one public or re-exported path does not create more than one closed instance.

Declarations in an internal module require internal-use acknowledgement from consuming packages even when the
declaration itself is public.

The effective reachability of a type-associated member is capped by the owning type, the member's declaring module, and
the member's own visibility. An inherent implementation does not create another visibility or activation boundary.

A public API exposes internal declarations only through an explicit public wrapper whose public signature does not
require internal access.

## Navigation

- [Language index](../index.md)
- [Declarations index](../declarations.md)
- Previous: [Declaration names, lookup, and identity](declaration-names-and-identity.md)
- Next: [Directives](directives.md)
