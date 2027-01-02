# Trusted modules

A module declaration can include `trusted`.

```bray
trusted module runtime.memory;
```

Block module declarations can also be trusted:

```bray
trusted module runtime.memory
{
    ...
}
```

The `trusted` modifier permits trusted declarations in that module.

It does not make ordinary declarations in the module trusted.

Trusted declaration semantics are defined in [Contracts and trust](../contracts-and-trust.md).

If a module has split declarations, all declarations that contribute to that module share the same trusted-module state.

Split declarations of the same module must agree on whether the module is trusted.

A module also has to be trusted to use an [internal declaration of a trusted
module](../declarations/visibility-and-reachability.md#internal-declarations-of-trusted-modules) that belongs to another
package.

A trusted module declaration is rejected when the module has no reason for it. A reason is a trusted declaration, or the
use of such an internal declaration. Parts that the build doesn't enable count too. An acknowledgement of internal
access in code that the build leaves out counts as a reason, because what it names isn't checked.

A non-trusted module cannot contain trusted declarations.

A trusted lambda counts as a trusted declaration for these rules.

A build accepts a trusted module only from the standard library and from packages whose trusted code it accepts
explicitly.

A module declaration can combine `trusted` with module visibility.

```bray
trusted internal module runtime.memory;
```

## Navigation

- [Language index](../index.md)
- [Modules and packages index](../modules-and-packages.md)
- Previous: [Module visibility](module-visibility.md)
- Next: [Module bodies](module-bodies.md)
