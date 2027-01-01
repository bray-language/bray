# Standard-library declarations

A **standard-library declaration** is an ordinary declaration supplied by a standard-library package.

## The packages `core` and `std`

The standard library consists of the root packages `core` and `std`.

`core` declares what the language itself relies on, such as the logical run of a program, conversions, the methods of
numbers, characters and texts, and the types behind [template
literals](../expressions/literal-expressions.md#template-literals). It has no dependencies. It shares its namespace with
the [built-in modules](built-in-declarations.md), such as `core.memory`, and a path under `core` resolves the same way
for both.

`std` declares everything else, such as collections, files, threads and tasks. It depends on `core`.

The `core` and `std` package namespaces are reserved exclusively for standard-library packages and, under `core`, for
built-in modules. Target properties and private runtime ABI symbols do not occupy these paths.

User and vendored packages cannot declare the package identities `core` and `std` or an identity beneath one of these
reserved package namespaces.

Source can use a reserved package identity only when the package and build layer explicitly classifies it as
standard-library source. That classification controls package identity only. It does not grant trusted implementation
capabilities or change any module, declaration, contract, ownership, capability, or checking rule.

The package and build layer supplies `core` and `std` as explicit package inputs. This does not make any declaration
ambient, and a standard library is never downloaded or searched for implicitly.

## Visibility and contracts

Standard-library declarations are not automatically visible.

Source code can use a standard-library declaration only when the declaration is reachable through the root of its
package and visible through normal import or path rules.

When this specification writes a standard-library declaration without a body, that bodyless form describes the
declaration surface and contract.

It is not source syntax that standard-library packages can write.

A conforming standard-library package provides the declaration through ordinary Bray source, trusted Bray source, or
another declared dependency mechanism allowed by the dependency and trust rules.

For concurrency and parallelism, public policy and owner behavior are ordinary Bray source. Trusted Bray or private
linked dependencies can supply raw representation and platform mechanisms, but they do not replace the public Bray
implementation with a foreign-language semantic subsystem.

A private linked declaration does not imply that its implementation is foreign code. It can resolve to a separately
compiled Bray runtime artifact. Only an actual crossing into a foreign ABI follows the foreign-call rules.

If a declaration has no ordinary standard-library implementation because Bray provides it, it is a built-in declaration,
not a standard-library declaration.

Standard-library declarations do not create ambient behavior.

Importing a standard-library declaration follows the same rules as importing any other declaration.

It does not execute code, initialize modules, or silently extend overload sets, implementation overload families,
operators, conversions, or behavioral contracts.

A `using std.some.path` declaration makes that qualified path available according to normal path rules.

It does not make `some`, `path`, or the final declaration name available as an unqualified name.

## Navigation

- [Language index](../index.md)
- [Built-in and standard library index](../built-ins-and-standard-library.md)
- Previous: [Built-in trait implementations](built-in-trait-implementations.md)
- Next: [Standard-library recognition](standard-library-recognition.md)
