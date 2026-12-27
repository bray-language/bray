# Time library

`std.time` separates elapsed time, absolute instants, civil calendar values, and timezone interpretation. These are
separate models because their identities and arithmetic answer different questions. Public language behavior belongs in
[I/O and platform services](../language/io-and-platform-services.md).

## Value and policy boundaries

Durations describe exact elapsed spans. Monotonic readings belong to a process-local clock identity. Timestamps identify
absolute instants independently of calendars. Civil dates and times acquire an absolute interpretation only through an
offset or timezone. Calendar periods remain distinct from elapsed durations.

Named zones are immutable descriptions backed by a known database version. Zoned values retain the timestamp as the
instant's identity and derive civil fields from zone rules. Public identities remain meaningful across serialization.
Process-local provider handles do not escape into package interfaces or serialized values.

The API makes policy choices explicit. Validation does not silently normalize invalid calendar input, and conversion
exposes ambiguity or gaps rather than guessing the caller's intended instant. Parsing and formatting remain strict and
locale-independent at this layer. Localized presentation belongs to locale services.

## Calendar and text

Bray code does the calendar arithmetic and reads and writes the texts. It counts in seconds and days and keeps the
nanoseconds apart, so every year of the calendar has the same precision. These operations work in constants where their
inputs allow it, and a program that uses only them contains no native time code.

## Timezone provider

A pinned revision of Howard Hinnant's `date` and `tz` libraries supplies the timezone rules. The toolchain also pins IANA
timezone data and CLDR Windows-to-IANA mappings. Their provenance is part of the selected toolchain, so host libraries
and runtime downloads cannot change time behavior.

The provider answers only questions about a zone: its name, the rule at a moment, and the moments of a local time. The
questions and answers are whole seconds, because timezone rules never change within a second. Bray adds the nanoseconds
and derives the civil fields.

The libraries give right answers only near the years that people use. The provider therefore asks about a year far in the
past or the future through one that has the same calendar and the same rules, a multiple of 400 years away.

Demanded provider code and timezone data link from toolchain-supplied static support. Products require no separately
installed provider DLL, C++ runtime package, or timezone database.

Bray owns the public types, failures, and policy vocabulary. A small private C ABI exchanges fixed-width values,
caller-owned buffers, and opaque local identities. C++ layouts, allocators, and exceptions remain behind that boundary.
Failures cross it as closed status values. Host-zone discovery maps native identities into the pinned IANA namespace and
can report that no deterministic mapping is available.

## Demand and retention

The timezone database belongs to named-zone support. Selecting calendar, clock, filesystem or process services must not
pull the provider into a product. Target artifact metadata records the provider's inputs, while public package interfaces
contain ordinary Bray declarations. This keeps third-party names and physical database locations out of the public
semantic model.

Timezone loading is demand-driven and thread-safe. The database stays in memory from the first use until the process
ends, and holds each zone once. A zone value is therefore a plain identity that needs no owner and can be copied.

Blocking time operations announce that they block, like other platform services. An asynchronous wrapper
carries its deferred requirements, so starting it or awaiting it checks them where it runs.

## Related documents

- [I/O and platform service design](io-and-platform-services.md)
- [Standard library](standard-library.md)
- [Async runtime](async-runtime.md)
