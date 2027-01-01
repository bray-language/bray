# Memory helpers

Besides its [built-in declarations](core-memory-declarations.md), `core.memory` has helpers that the package `core`
declares in Bray. They are:

- [layouts](layout-helpers.md),
- [owners of allocations and buffers](raw-allocation-and-buffers.md),
- owners and views of [uninitialized storage](uninitialized-storage-and-anchored-borrows.md),
- [pointers to memory of a device](device-memory.md).

The helpers use ordinary `using` and visibility rules, like the built-in declarations of `core.memory`. None of them is
ambient.

A helper that performs a built-in operation keeps its contract. It is safe only when it proves, owns or establishes
every guarantee that the operation requires. Otherwise it writes the remaining guarantees as requirements of its own,
and a call is trusted. A helper never grants a capability that its caller doesn't have, and never hides an obligation of
the caller.

A few helpers have a [recognized identity](../built-ins-and-standard-library/conformance-catalog.md), which lets
checking, constant evaluation and target availability rely on their contract. A declaration with the same name but
another identity is checked as an ordinary declaration.

## Internal helpers

The internal `copy_bytes` and `fill_bytes` helpers operate on initialized slices and check the destination extent
before bulk copying or filling. `copy_bytes_from_pointer` exposes readable, initialized source storage as caller
obligations and checks its destination slice. These helpers share the existing overlap-safe copy and bulk fill
operations.

The internal trusted `fill_spare_bytes` and `copy_spare_bytes` helpers initialize a contiguous byte-buffer suffix
after checking the source and available capacity. They report the resulting initialized prefix so its owner can
commit the initialized count. Filling uses the existing bulk fill operation and copying uses overlap-safe byte copying.
They have ordinary Bray bodies and require no separate native implementation.

The internal trusted `mutex_guard_pointer`, `spin_lock_guard_pointer`, and `rw_lock_guard_pointer` declarations
publish writable, initialized, exclusive access to storage protected by their corresponding live guards. Guard
construction follows successful exclusive acquisition, and consuming release ends that authority. Their guarantees
depend on the guard and protected lock remaining live. An inactive guard cannot produce storage access.

The internal trusted `slice_pointer<T>` and `slice_pointer_mut<T>` helpers produce an address for a checked prefix of an
initialized slice. They check the requested element count against the slice length before returning. Shared slices
establish readable, aligned, initialized storage for that prefix. Mutable slices also establish writable storage. An
empty prefix returns the null pointer and grants no access to an element. Their Bray bodies use the ordinary slice
bounds and address operations. These helpers require no built-in identity or native implementation.

These addresses retain the ordinary raw-pointer copy and lifetime rules. Their trusted access conditions depend on
the source storage and capability remaining valid. The address itself does not extend the source borrow or lifetime.

## Owners of storage

Sparse collections store owned nullable elements in initialized raw buffers. Access and removal inspect the actual
nullable payload before borrowing or moving an element. Hash-table bucket words and ordered-tree links describe the
search structure and do not establish initialization authority over a separate buffer. Ordinary field construction or
replacement therefore cannot turn absent storage into a usable element. Remaining present elements retain ordinary
buffer ownership and cleanup even when search metadata is inconsistent or an earlier element's cleanup panics.

A trusted declaration that returns a borrow of a raw place gives it the dependency that its result contract states.
Synchronization guard, mapped region, output wrapper, and foreign owner names are not recognized. Ordinary library
products build safe accessors by storing authority and returning borrows of raw places from trusted declarations.

`Output<T>` owns one protected output slot. `InPlace<T>` borrows an existing protected slot for scoped construction.
Their safe `write` operations commit Bray values. Native boundaries use the trusted pointer and value-extraction methods
after establishing the initialization predicate. `destroy_initialized` consumes the tracked value through ordinary
lifecycle cleanup. `AnchoredView<T, Owner>` and `AnchoredViewMut<T, Capability>` store the checked borrow with its exact
authority. Their safe accessors use ordinary reborrowing and never perform another raw-to-borrow conversion.

## Navigation

- [Language index](../index.md)
- [Targets, layout, ABI, and raw memory index](../targets-layout-abi-and-raw-memory.md)
- Previous: [Uninitialized storage and anchored borrows](uninitialized-storage-and-anchored-borrows.md)
- Next: [Raw allocation and buffers](raw-allocation-and-buffers.md)
