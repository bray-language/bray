# Using declarations

Syntax follows the [using and export declarations grammar](../syntax-grammar.md#using-and-export-declarations).

A `using` declaration records that a module, package path, or declaration path is intentionally used by the current
module.

```bray
using geometry.shapes;
using core.convert;
```

A named cross-module reference requires a matching dependency declaration and appropriate access to its target. An
internal path also requires acknowledgement under [accessibility and ambient names](#accessibility-and-ambient-names).

A `using` declaration creates neither unqualified names nor aliases, and it does not extend function overload sets. It
brings in the [trait implementations](#trait-implementations) that its path covers. Declaring the dependency executes no
code and initializes no module.

Use of an internal module or declaration path from a consuming package requires `using internal` or a local `internal`
access acknowledgement.

```bray
using internal details;
using internal details.ParserState;
```

`using internal` applies to specific modules, declarations, or declaration paths.

## Dependency coverage

Every named reference into another logical module requires a matching `using`. This includes expression and type
paths, declaration signatures, contracts, defaults, exports, and implementation references. Source modules in the
current package and modules supplied by compiled dependencies follow the same rule. A fully qualified spelling
identifies the target but does not establish the dependency.

A `using` path covers that path and paths extending it by complete `.`-separated components. A package path covers
its modules and their declarations. A module path covers that module and its descendants. A declaration path covers
that declaration and its members. It does not cover siblings or a name sharing only part of a component.

For example, `using geometry.shapes.Circle;` covers `geometry.shapes.Circle` and its member paths. It does not cover
`geometry.shapes.Square`, `geometry.shapes.CircleCache`, or another spelling of the same declaration through a
re-export.

Coverage follows the source namespace path at the reference. A consumer of `facade.Item` declares a dependency on
`facade` or the narrower re-exported path. It does not thereby gain permission to name the provider's other modules.
An imported module's own dependencies remain its dependencies. Checked definitions retain their definition-site
dependencies when used by a consumer.

Selecting members of an obtained value does not itself spell a provider module path. It does not require inventing
a dependency on a module hidden behind an API. An implementation of another package that a member comes from has to be
[brought in](#trait-implementations).

A `using` declaration binds its own target without requiring an earlier dependency declaration. Its target must
still exist, have the appropriate accessibility, and satisfy the ordinary name-collision rules.

## Trait implementations

A `using` declaration also brings trait implementations of other packages into the
[coherence domain](../types/implementations.md#trait-coherence) of the current package:

- A path to a module brings in the trait implementations that the module and its descendants declare or re-export.
- A path to a package brings in those of all its modules.
- A path to a named implementation brings in only that implementation.
- A path to any other declaration brings in no implementations.

The implementations of an internal descendant and those behind an internal re-export need `using internal`.

```bray
module application;

using std.collection;

func total_length(pos names: &std.collection.List<string>) -> usize
{
    let mut length: usize = 0;

    for name in names.*
    {
        length = length + name.length();
    }

    return length;
}
```

The `using` declaration makes `List` available, and also the implementation that lets a loop go through a list.

When two implementations of the same trait for the same type would both be brought in, the program is rejected. A `using`
declaration with a narrower path keeps one of them out.

## Logical module scope

A module's dependency declarations apply across all enabled contributions to that same logical module, including
split source units and repeated block contributions. Contribution order does not affect availability. Repeating the
same dependency in another contribution is permitted.

A different block module has its own dependency declarations. It does not inherit declarations from a preceding
source-unit contribution, another block, or a dotted parent module.

References within the current logical module need no self-import, including qualified references to its own
declarations. The current package itself contributes no additional ordinary declaration scope.

## Accessibility and ambient names

Dependency availability and internal acknowledgement are separate obligations. `using internal` declares the
dependency and acknowledges the specified internal path. Ordinary `using` declares the dependency without that
acknowledgement. Local `internal` can acknowledge access at a reference after its dependency has been declared.
An internal declaration of a trusted module that belongs to another package also needs a [trusted
module](../declarations/visibility-and-reachability.md#internal-declarations-of-trusted-modules) at the use.

Neither local `internal` nor `trusted` supplies a missing dependency declaration. Package-wide internal
acknowledgement does not grant access to internal declarations.

Built-in names provided directly in the ambient scope remain available without `using`, including the specified scalar,
type-form, predicate and capability names. Built-in `target` properties are ambient, including in contribution gates.
Named modules such as `core.memory` require `using`. Standard-library and runtime source follow the same dependency
rules as other source.

## Qualified dependency example

Example: these source units belong to the same package. The first contributes the provider module:

```bray
module geometry.shapes;

func answer() -> i32
{
    return 42;
}
```

The second unit is accepted:

```bray
module application;

using geometry.shapes;

func value() -> i32
{
    return geometry.shapes.answer();
}
```

Removing only `using geometry.shapes;` rejects the reference in `value`, even though it is fully qualified.
Sharing a package does not declare a cross-module dependency. [Dependency coverage](#dependency-coverage) applies to
the path written at the reference.

## Navigation

- [Language index](../index.md)
- [Modules and packages index](../modules-and-packages.md)
- Previous: [Module bodies](module-bodies.md)
- Next: [Re-exports](re-exports.md)
