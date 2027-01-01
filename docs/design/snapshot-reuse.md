# Snapshot reuse design

A source edit creates a new immutable compilation snapshot. The work after the edit should depend on what the edit
changed, not on the size of the product. This document describes the identities and dependencies that make this
possible. [Compiler architecture](compiler-architecture.md#snapshots-and-reuse) places it among the other design rules.

## What an edit changes

Most edits change one body and leave every declaration as it was. Such an edit changes three things: the text of one
source, the positions of everything behind the edit, and the meaning of one body. Only the last one is relevant to
semantic results.

Other edits add, remove or change a declaration. They change the names in one module or type and the meaning of what
uses them.

Reuse therefore rests on two rules:

- A semantic result never contains a text offset or a source version.
- A semantic result depends on the pieces of syntax and the symbols that it read, not on the source that contains them.

## Surface and bodies

The syntax of a source unit divides into one surface and a sequence of bodies. A body is the block of a callable or the
defining expression of a constant, a static or a predicate. The surface is everything else, including signatures, type
expressions, default values and contract clauses.

Bodies do not nest. A lambda, or a declaration inside a block, belongs to the body around it. The number of bodies in a
source therefore changes only when its surface changes.

Consumers of the surface receive a tree in which every body is hollow. A hollow body keeps its kind and its extent but
has no children. A consumer cannot read a body by accident.

## Positions

A stable position names a region of a source and an offset in that region. Each declaration of a module or a type has
regions of its own: its body, and the parts of its surface around its body and around the declarations in it. The offset
counts the tokens and the token text before the position and skips trivia.

The regions are also the inputs of semantic work. An edit in a body changes the content of its region alone. Comments
and spaces between declarations belong to no region. Inside a signature or a body they count, because a message can
quote the text there. A region with a syntax error always counts as changed, because the error names a place in the
text.

Regions have numbers in source order, with gaps between them. A new declaration takes numbers from the gap at its place.
A declaration is found again by its container, its kind and its name, and keeps its numbers. So an edit of one
declaration leaves every position in the others equal. When a gap is full, only regions near it get new numbers, and an
edit counts these as changed.

Stable positions have the same order as text positions, so containment and source order remain direct comparisons. A
fresh load and an updated snapshot agree on that order, but not on the numbers. No result shows a number.

Syntax anchors, bound units, local scopes and semantic diagnostics hold stable positions only. The end of a region has
its own position, so an anchor that contains a whole body or a whole declaration also stays equal.

Each source snapshot owns the table that maps stable positions to text. Rendering, language tooling, debug information
and syntax lookup are the consumers of that table. The two kinds of position have different types, so a consumer cannot
use one where it needs the other.

## Unit identity

A bound unit is identified by its owner, its kind and its anchor. A constant expression in a type or a generic argument
is also identified by the type that it is checked against, because the arms of an overload can declare different types
for one argument. Compact unit numbers are local to a chain of snapshots.
A revised snapshot inherits the numbers of the units that still exist and gives new numbers to new ones. A number is
never given to a second unit in the same chain.

## Symbol identity

Declarations and source symbols have numbers in source order, with gaps between them. A declaration that is still there
after an edit keeps its number, and so does its symbol. A new one takes a number from the gap at its place. When a gap
is full, the numbers around it move apart, and an edit counts these declarations as changed. Moving them costs time in
proportion to the declarations that move, so a full gap is never more than a slow edit.

The declaration table and the symbol graph are built again after each edit of a surface, as continuations of the
previous ones. This is cheap compared with the semantic work that depends on them. Imported symbols have a range of
numbers of their own, which depends on the imported interfaces alone.

## Invalidation

Creating a snapshot parses the changed sources and compares the content of their regions with the previous snapshot.
Then it builds the declarations and the symbols again and compares them too. Parsing and comparing are cheap compared
with the semantic work that they save.

A result can depend on three kinds of input: a range of regions, a piece of the declarations or the symbols, and
another result. A piece is what one question reads, such as the record of a symbol, the meaning of one name in a module,
or all symbols of a kind. The tables record the piece at the place where they answer, so no consumer can forget it. A
question without an answer depends on its piece too, because a new declaration can answer it. A result that comes from
most of a table depends on the whole table.

A changed input invalidates the results that read it and everything that depends on them. All other results move to the
new snapshot and share their storage. A result that reads positions, such as syntax lookup by offset, depends on the
source text and does not survive an edit of that source.

Imported interfaces are inputs of their own. A decoded interface depends on no source of the product and survives every
source edit. So do the imported symbols and their decoded semantics, because their numbers do not depend on the source
symbols. This matters for a small product, where the imported packages are much larger than the product itself.

A result that covers the whole product must not become the only way to a narrow answer. A lookup of one declaration's
body unit depends on the surface of that declaration. The inventory of all units also depends on bodies, because a
lambda can have contract clauses. These are separate results.

The check of the package is made of the checks of its sources, and each of them is a result of its own. So the check
after an edit repeats the sources that the edit affects. A language server asks for one of these results to report the
errors of an open file, and the check of the package uses it again.

The previous snapshot can still compute results while the next one is made. The next snapshot first fixes which results
it takes over and then copies the semantic values. So it holds every value that these results use.

Correct reuse takes priority over more reuse. A result without a complete dependency record is recomputed.

## Retention

A snapshot holds the results that were valid when it was created and those that it computed. The new snapshot keeps no
reference to the previous one. Unit numbers of units that no longer exist are dropped in the same step.

Most results survive an edit, so the snapshots of a chain share them. Each snapshot only adds what it computes and marks
what an edit invalidates. The cost of an update therefore follows the edit, not the number of results that survive it. An
invalidated result stays in memory while other results are shared with it. When the changes since then reach a fixed share
of the shared results, the next snapshot arranges the valid ones again and drops the others. So the invalidated results
take a bounded part of the memory, and the cost of arranging is spread over many edits.

The semantic value store grows by interning and is shared along a chain, so values stay in it after the results that
created them are dropped. A chain therefore ends when its updates have dropped many times more results than it holds.
The next snapshot starts without reused results. The work of the edits before it is much larger than the work of this fresh
start. Memory is bounded by the size of the product, not by the number of edits.

## Evidence

Reuse is an optimization, so it must not be observable in results. A test applies sequences of edits, including changed
declarations, renames and deletions, and compares the diagnostics of each updated snapshot with a fresh load of the same
sources. A second test computes every result of an updated snapshot again and compares it with the kept one. It finds a
missing dependency before that dependency leads to a wrong message. Tests for shared storage state which results survive
an edit. A measured replay of edits against the standard library guards the latency.

## Related documents

- [Compiler architecture](compiler-architecture.md)
- [Declaration discovery](declaration-discovery.md)
- [Symbols](symbols.md)
- [Binder](binder.md)
- [Compiler diagnostics](compiler-diagnostics.md)
