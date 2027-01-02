# Axiom 13: Access is open and acknowledged

Every declaration is public or internal. Bray has no declaration that other packages can never reach.

A public declaration is part of what a package promises to its users. An internal declaration is an implementation
detail. The package can change it without regard to code outside.

Declarations are public by default. An author marks what is internal, so the boundary of a package is a deliberate
statement.

Within its package, an internal declaration is used like any other. Code of another package can use it too, but
acknowledges that in source, for one use or for one path. The dependency is then visible to readers, reviewers and
tools, and nobody depends on an implementation detail by accident.

An acknowledgement covers only the path it names. It does not extend to other internal declarations, and it does not
pass on to the users of the code that makes it.

A public API does not expose internal declarations. It offers a public wrapper that its users can call without an
acknowledgement.

Trusted code relies on what its module keeps internal. Changing that from outside is as powerful as trusted code, so
only a trusted module can use an internal declaration of a trusted module in another package. Everything stays within
reach. The module that reaches for it says `trusted`, and the build has to accept the trusted code of its package.

Apart from that, acknowledgement gives access and nothing more. The rules for ownership, borrowing, mutation, contracts
and trusted capabilities apply to internal declarations as they do to public ones.
