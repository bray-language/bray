use std::collections::BTreeMap;
use std::sync::Arc;

use bray_bound_tree::StorageProjection;
use bray_ir::{MirOperand, MirOperationId, MirOperationKind, MirPlace, MirProjection, MirStorageId};
use bray_symbols::{AccessPath, AccessPathStep, BorrowKind, CallFacts, StaticSymbolId, TypeId};

use crate::flow::writes::WriteSet;

/// What a declaration says about the borrows in one of its inputs.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InputBorrows {
    /// The input isn't taken by borrow. The callee owns what it gets, so it can return it and store it.
    Owned,
    /// The call lends a borrow. The result holds it only when it is `kept`, and the callee stores it only when it is
    /// `stored`.
    Lent {
        /// Whether the result can keep the borrow.
        kept: bool,
        /// Whether the callee can store the borrow in what its inputs let it change, because a type there has a place for
        /// it.
        stored: bool,
    },
}

/// What the types behind the references in a call's result have a place for of a borrow that the call lends.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PlaceBehind {
    /// Neither the borrow nor one of a part of what it borrows.
    Nothing,
    /// Only a borrow of a part of what it borrows. Callers don't expect the result to lead to one.
    Part,
    /// The borrow, so callers expect the result to lead to it.
    Whole,
}

/// What a call's result can depend on among the borrows already inside one of its inputs.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StoredBorrows {
    /// The borrows stored directly in the input, or in what a lent input's borrow reaches, and what they reach.
    Kept,
    /// Only what those stored borrows reach.
    Behind,
    /// Nothing, because the declaration lists what the result depends on and doesn't name the input.
    Nothing,
}

/// Where in an input a call stores no borrow that was already inside another value that it is lent, because the
/// declaration hides the guarded storage that could take it in.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ClosedStorage {
    /// Whether it stores none in the value that the input borrows.
    pub value: bool,
    /// Whether it stores none behind the borrows that are already inside the input, although it can store others there.
    pub behind: bool,
}

/// What a declaration says about its inputs.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DeclaredInputs {
    /// The position of the first parameter, which comes after a receiver.
    pub first_parameter: u32,
    /// The inputs in the order of the declaration, where a receiver comes first.
    pub inputs: Box<[InputBorrows]>,
    /// For each input, what the result can depend on among the borrows already inside it.
    pub stored: Box<[StoredBorrows]>,
    /// For each input, what the types behind the references in the result have a place for of the borrow that the call
    /// lends through it.
    pub leads_to_lent: Box<[PlaceBehind]>,
    /// For each input, whether the references in the result can lead to a borrow stored directly in the input. Otherwise
    /// they lead only to what such borrows reach.
    pub leads_to_stored: Box<[bool]>,
    /// For each input, whether a call can store a borrow behind the borrows that are already inside the input. It can't
    /// where the declaration hides those borrows behind a type that it doesn't know.
    pub stores_behind: Box<[bool]>,
    /// For each input, whether a call can only move or end the values with the borrows that are already inside the input,
    /// each as a whole, because the declaration hides those values behind types that it knows nothing about. It is empty
    /// when that is so for no input.
    pub moves_whole: Box<[bool]>,
    /// Whether the result has a part, not behind its references, with a type that the declaration doesn't know.
    pub gives_unknown: bool,
    /// For each input, where a call stores no borrow that was already inside another value that it is lent. It is empty
    /// when it can store one everywhere.
    pub closed: Box<[ClosedStorage]>,
    /// Whether the result can contain a future or a task. Its completion value may then hold what the result keeps.
    pub completes_later: bool,
    /// Whether a clause of the declaration lists the lent borrows that the result depends on. Otherwise the type of the
    /// result says it, which tells nothing about raw pointers.
    pub lists_borrows: bool,
    /// The parts of lent inputs that the clauses name, for the inputs that a clause names only parts of. Each part is
    /// the steps of a clause entry after its root.
    pub parts: Box<[InputPart<Arc<[AccessPathStep]>>]>,
    /// The parts of inputs in which the result can keep stored borrows, for the inputs that the `borrows(...)` clause names
    /// only parts of.
    pub stored_parts: Box<[StoredPart<Arc<[AccessPathStep]>>]>,
    /// The entries of the `borrows(...)` clause for storage that no input leads to: those with a static as their root, and
    /// `external`.
    pub outside: Box<[AccessPath]>,
    /// What a call may change, when a clause of the declaration says it.
    pub writes: Option<WriteSet>,
    /// The `isolated(...)` conditions that a call requires.
    pub required: Box<[DeclaredIsolation]>,
    /// The `isolated(...)` postconditions. Callers and the body read each one for the whole inputs where it says that a
    /// call stores no borrow of one input in what the other leads to.
    pub isolated: Box<[DeclaredIsolation]>,
}

/// An `isolated(...)` condition of a declaration that names storage which an input leads to.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DeclaredIsolation {
    /// The storage that nothing may point into.
    pub storage: InputPath,
    /// What the storage is isolated from, or none for `external`.
    pub from: Option<InputPath>,
}

/// An input of a declaration or a part of it, as a condition names it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InputPath {
    /// The position of the input.
    pub position: u32,
    /// The steps from the input.
    pub steps: Arc<[AccessPathStep]>,
}

impl InputPath {
    /// Returns the path that names a whole input.
    pub(in crate::flow) fn whole(position: u32) -> Self {
        Self { position, steps: Arc::default() }
    }

    /// Whether the path names the input itself.
    pub(in crate::flow) fn is_input(&self) -> bool {
        self.steps.is_empty()
    }

    /// Whether the path names storage in the target of the input, and not in the input itself.
    pub(in crate::flow) fn in_target(&self) -> bool {
        matches!(self.steps.first(), Some(AccessPathStep::Target))
    }
}

impl DeclaredIsolation {
    /// Whether the condition names the whole target of the one input and the whole other input.
    pub(in crate::flow) fn is_whole(&self) -> bool {
        *self.storage.steps == [AccessPathStep::Target] && self.from.as_ref().is_none_or(InputPath::is_input)
    }

    /// Whether the value that the storage is isolated from leads to the storage itself, because the path to the storage
    /// goes through a reference in that value. Such a condition never holds.
    pub(in crate::flow) fn leads_to_itself(&self) -> bool {
        self.from.as_ref().is_some_and(|from| {
            from.position == self.storage.position
                && self
                    .storage
                    .steps
                    .strip_prefix(&*from.steps)
                    .is_some_and(|rest| rest.contains(&AccessPathStep::Target))
        })
    }

    /// Whether the condition isolates everything that one borrow in the first input borrows from the whole second input.
    pub(in crate::flow) fn isolates_borrow(&self, storage: u32, from: u32) -> bool {
        let is_target = matches!(
            &*self.storage.steps,
            [within @ .., AccessPathStep::Target] if !within.contains(&AccessPathStep::Target)
        );

        self.storage.position == storage && is_target && self.from == Some(InputPath::whole(from))
    }
}

/// A part of a lent input that the clauses of a declaration name.
///
/// An input that a clause names only parts of has a part for each, and one with an empty path when the other clause
/// names the whole input. The parts may overlap, and each says what holds for the storage within it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InputPart<Path> {
    /// The position of the input.
    pub position: u32,
    /// The way from the input to the part.
    pub path: Path,
    /// Whether the result can keep a borrow of the part.
    pub kept: bool,
    /// Whether the result keeps only a shared borrow of the part, though the input may be lent mutably.
    pub shared: bool,
    /// Whether a call can change the part.
    pub written: bool,
}

/// A part of an input whose stored borrows the result of a call can keep.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StoredPart<Path> {
    /// The position of the input.
    pub position: u32,
    /// The way from the input to the part.
    pub path: Path,
    /// The kind of borrow of the part itself that the result can keep too. Without one it keeps only the borrows that the
    /// part holds.
    pub borrow: Option<BorrowKind>,
}

/// A part of an input whose stored borrows a result can keep, in a body.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PlacedStoredPart {
    /// The part, as the way to it from what the input's borrow leads to. The way ends at the first raw pointer.
    pub part: StoredPart<PlacedPath>,
    /// The way to what the declaration names behind that pointer. Trusted code vouches that the result leads there, when
    /// nothing tells which part of the input it comes from.
    pub memory: Option<PlacedPath>,
}

impl DeclaredInputs {
    /// Returns what the declaration says about the input at a position.
    pub(in crate::flow) fn input(&self, position: u32) -> InputBorrows {
        usize::try_from(position)
            .ok()
            .and_then(|position| self.inputs.get(position))
            .copied()
            // A variadic argument has no parameter.
            .unwrap_or(InputBorrows::Owned)
    }

    /// Returns whether the result can keep something that a call gets through the input at a position.
    pub fn keeps(&self, position: u32) -> bool {
        matches!(self.input(position), InputBorrows::Lent { kept: true, .. })
            || self.stored(position) != StoredBorrows::Nothing
    }

    /// Returns whether the references in the result can lead to the borrow that a call lends through the input at a
    /// position.
    pub(in crate::flow) fn leads_to_lent(&self, position: u32) -> bool {
        self.place_behind(position) == PlaceBehind::Whole
    }

    /// Returns what the types behind the references in the result have a place for of the borrow that a call lends through
    /// the input at a position.
    pub(super) fn place_behind(&self, position: u32) -> PlaceBehind {
        usize::try_from(position)
            .ok()
            .and_then(|position| self.leads_to_lent.get(position))
            .copied()
            // A variadic argument has no parameter.
            .unwrap_or(PlaceBehind::Whole)
    }

    /// Returns whether the references in the result can lead to a borrow stored directly in the input at a position.
    pub(in crate::flow) fn leads_to_stored(&self, position: u32) -> bool {
        usize::try_from(position)
            .ok()
            .and_then(|position| self.leads_to_stored.get(position))
            .copied()
            // A variadic argument has no parameter.
            .unwrap_or(true)
    }

    /// Returns whether a call can store a borrow behind the borrows that are already inside the input at a position.
    pub fn stores_behind(&self, position: u32) -> bool {
        usize::try_from(position)
            .ok()
            .and_then(|position| self.stores_behind.get(position))
            .copied()
            // A variadic argument has no parameter.
            .unwrap_or(true)
    }

    /// Returns whether a call can only move or end the values with borrows inside the input at a position as a whole.
    pub(in crate::flow) fn moves_whole(&self, position: u32) -> bool {
        usize::try_from(position)
            .ok()
            .and_then(|position| self.moves_whole.get(position))
            .copied()
            .unwrap_or(false)
    }

    /// Returns whether the result can hold the values with borrows inside the input at a position only behind its
    /// references.
    pub(in crate::flow) fn is_kept_behind(&self, position: u32) -> bool {
        !self.gives_unknown && self.moves_whole(position)
    }

    /// Returns where in the input at a position a call stores no borrow that was already inside another value that it is
    /// lent.
    pub(in crate::flow) fn closed(&self, position: u32) -> ClosedStorage {
        usize::try_from(position)
            .ok()
            .and_then(|position| self.closed.get(position))
            .copied()
            .unwrap_or_default()
    }

    /// Returns what the result can depend on among the borrows already inside the input at a position.
    pub(in crate::flow) fn stored(&self, position: u32) -> StoredBorrows {
        usize::try_from(position)
            .ok()
            .and_then(|position| self.stored.get(position))
            .copied()
            // A variadic argument has no parameter.
            .unwrap_or(StoredBorrows::Kept)
    }
}

/// What the end of a value may change besides the value itself, from the least to the most.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum EndChanges {
    /// Nothing.
    Nothing,
    /// The memory that the value owns, which it releases.
    OwnedMemory,
    /// Anything that code outside the body can change.
    Anything,
}

/// What stays the same in a value when code that gets a value of another type, which can't replace the whole one, writes
/// to it through a mutable borrow.
#[derive(Clone, Debug)]
pub enum KeptParts {
    /// These immutable fields of a struct, which only a write to the whole value changes. There can be none.
    Fields(Arc<[StorageProjection]>),
    /// The whole value, because every field is such a field. Only what its references reach can change.
    Whole,
}

/// The paths to the parts of a struct that code can change through a shared borrow.
pub type SharedChanges = Arc<[Box<[StorageProjection]>]>;

/// What the loans of a body need to know about its types and callees.
#[derive(Clone, Copy)]
pub struct BorrowRules<'body> {
    /// Whether a value of a type can contain a borrow.
    pub carries_borrows: &'body dyn Fn(TypeId) -> bool,
    /// Whether a value of a type can contain a borrow that isn't a raw pointer. A call can't change a raw pointer that
    /// it gets, and trusted claims follow the memory that it addresses.
    pub carries_references: &'body dyn Fn(TypeId) -> bool,
    /// Whether a value of a type can contain a borrow that the body itself can name.
    ///
    /// A type parameter stands for a type that the body doesn't know. A value of it holds what it came with, and it can
    /// take in another borrow only through a trait that the body may use.
    pub names_borrows: &'body dyn Fn(TypeId) -> bool,
    /// Whether code that gets a value of an input's type can store a borrow in what the value leads to.
    pub leads_to_borrows: &'body dyn Fn(TypeId) -> bool,
    /// Whether a value of an input's type has a mutable borrow, so that code that gets the value can change what it leads
    /// to, whatever can be stored there.
    pub changes_targets: &'body dyn Fn(TypeId) -> bool,
    /// Whether code that gets a borrow of a type can store a borrow in more than the borrow's target, because the target
    /// leads to other storage that the code can change. Always true for a type that isn't a borrow.
    pub stores_behind_target: &'body dyn Fn(TypeId) -> bool,
    /// Whether code that gets a value of a type can store a borrow that the body itself can name in what the value leads
    /// to.
    pub stores_named: &'body dyn Fn(TypeId) -> bool,
    /// Whether code that gets a value of a type can store a borrow in what the value leads to, whatever the types are that
    /// the body doesn't know.
    pub stores_known: &'body dyn Fn(TypeId) -> bool,
    /// Whether a value of a type can contain more than one borrow, without what lies behind its borrows.
    pub holds_several: &'body dyn Fn(TypeId) -> bool,
    /// Whether the body can store a borrow behind a borrow that itself lies behind another borrow in a value of a type.
    pub stores_deeper: &'body dyn Fn(TypeId) -> bool,
    /// The positions of the inputs with borrows that the body can store behind and that its callers may not see, because
    /// the body implements a trait member whose declaration hides them.
    pub hidden_inputs: &'body [u32],
    /// Whether a value of a type has guarded storage that can take in a borrow, in it or behind a borrow in it. Code
    /// that gets only a shared borrow of the value can still store a borrow there.
    pub guards_borrows: &'body dyn Fn(TypeId) -> bool,
    /// Whether code that gets only a shared borrow of a value of a type can change the value, because it has atomic or
    /// guarded storage, in it or behind a borrow in it.
    pub changes_shared: &'body dyn Fn(TypeId) -> bool,
    /// Whether a value of a type has a place for a shared borrow, in it or behind a mutable borrow in it.
    pub takes_shared: &'body dyn Fn(TypeId) -> bool,
    /// Whether code that gets only a shared borrow of a value of a type could get a mutable borrow through it, because the
    /// type shows a mutable borrow, a raw pointer, or atomic or guarded storage.
    pub gives_mutable: &'body dyn Fn(TypeId) -> bool,
    /// Whether a value of a type leads to atomic or guarded storage behind a shared borrow, in a body where an
    /// `isolated(...)` condition has to be proven.
    pub shares_open_storage: &'body dyn Fn(TypeId) -> bool,
    /// Whether a value of a type has a place for a borrow or a raw pointer through which code can change what it leads to.
    /// Only for the types in a body that uses a static.
    pub leads_to_changes: &'body dyn Fn(TypeId) -> bool,
    /// The same without raw pointers. Only for the types in a body where a declaration says that a result can lead outside
    /// the program.
    pub changes_borrowed: &'body dyn Fn(TypeId) -> bool,
    /// The type of the target of a raw pointer type, or nothing for any other type.
    pub raw_pointer_target: &'body dyn Fn(TypeId) -> Option<TypeId>,
    /// Whether a value of a type leads to raw memory, for the types that calls with a declared write set get, and for every
    /// type in a body where an `isolated(...)` condition has to be proven.
    pub leads_to_pointers: &'body dyn Fn(TypeId) -> bool,
    /// The parts of structs and tuples that can hold a borrow, in a body where an `isolated(...)` condition has to be proven. A type
    /// whose fields aren't known is missing.
    pub borrowing_parts: &'body BTreeMap<TypeId, Vec<StorageProjection>>,
    /// Whether a value of a type leads to raw memory that can hold a borrow, in a body where an `isolated(...)` condition
    /// has to be proven.
    pub leads_to_raw_borrows: &'body dyn Fn(TypeId) -> bool,
    /// Whether a type can require something of its values, or of what they contain or borrow.
    pub can_have_requirements: &'body dyn Fn(TypeId) -> bool,
    /// What the callable that an operation runs declares, for a call and for an operation that replaces one. Without a
    /// known declaration the callee may return and store whatever it gets.
    pub declared: &'body dyn Fn(&MirOperationKind) -> Option<Arc<DeclaredInputs>>,
    /// The borrow of a trait view that a receiver comes from, when the call reads its method from the view. The receiver
    /// itself is only an address, so its own type doesn't say what the method can reach.
    pub viewed_receiver: &'body dyn Fn(&MirOperand) -> Option<TypeId>,
    /// What stays as it is in a value of the first type when code that gets a value of the second type writes to it
    /// through a mutable borrow. `None` when that code may replace the whole value.
    pub kept_parts: &'body dyn Fn(TypeId, TypeId) -> Option<KeptParts>,
    /// The paths to the parts of a struct that code can change through a shared borrow. Only they hold atomic or guarded
    /// storage. `None` for every other type, whose values change whole.
    pub shared_changes: &'body dyn Fn(TypeId) -> Option<SharedChanges>,
    /// What is known about the default value that an operation evaluates. One without facts may do anything.
    pub defaults: &'body BTreeMap<MirOperationId, CallFacts>,
    /// The inputs that can borrow from an earlier input, because the default of their parameter does.
    pub default_borrows: &'body [DefaultBorrow],
    /// What the end of a value of a type may change. Calls that the body makes for the end don't count.
    pub end_changes: &'body dyn Fn(TypeId) -> EndChanges,
    /// Whether the end of a value of a type runs code that can use the borrows in it. Calls that the body makes for the end
    /// don't count.
    pub end_reads: &'body dyn Fn(TypeId) -> bool,
    /// Whether a borrow of a static can't leave the body that makes it, because the static has one instance for each
    /// thread. The initializer of a static leaves its borrows to the rules for statics.
    pub stays_on_thread: &'body dyn Fn(StaticSymbolId) -> bool,
    /// Whether a borrow that a static holds can't leave the body that reads it either, because it can lead to a static
    /// that has one instance for each thread.
    pub contents_stay_on_thread: &'body dyn Fn(StaticSymbolId) -> bool,
    /// What the body's own declaration says. Without one, every input counts as owned.
    pub body: Option<&'body DeclaredInputs>,
    /// The parts of inputs that the declarations of the callables that operations run name, for each operation whose
    /// declaration names any.
    pub call_parts: &'body [(MirOperationId, Box<[PlacedPart]>)],
    /// The parts of its inputs that the body's declaration names.
    pub body_parts: &'body [PlacedPart],
    /// The parts of inputs whose stored borrows the results of operations can keep, for each operation that runs a
    /// callable whose declaration names only parts of an input.
    pub call_stored: &'body [(MirOperationId, Box<[PlacedStoredPart]>)],
    /// The parts of the body's inputs whose stored borrows its result can keep, for the inputs that the body's declaration
    /// names only parts of.
    pub body_stored: &'body [PlacedStoredPart],
    /// The elements in statics that the body's declaration names. Its entries for whole parts aren't among them.
    pub body_statics: &'body [PlacedStatic],
    /// The parts of the statics in `body_statics` that the calls of the body can change, as the declarations of their
    /// callees say.
    pub changed_statics: &'body [(MirOperationId, Box<[PlacedStatic]>)],
    /// The parts of statics that the results of operations can lead to, as the declarations of the callables and the
    /// bodies of the default values that they run say.
    pub call_statics: &'body [(MirOperationId, Box<[StaticPart]>)],
    /// The operations whose result can lead to storage outside the program.
    pub outside: &'body BTreeMap<MirOperationId, OutsideResult>,
}

/// What the result of an operation can lead to outside the program.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OutsideResult {
    /// A storage of the result's type, whose contents stand for all that the result leads to.
    pub storage: MirStorageId,
    /// Whether the declaration of the callable that the operation runs says it. Otherwise the result leads there only when
    /// a raw pointer that the operation gets leads to nothing in the body.
    pub is_named: bool,
}

/// A part of a static that the result of an operation can lead to.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StaticPart {
    /// The part, in storage of the body for the static.
    pub place: MirPlace,
    /// Whether the result can hold a borrow of the part. Otherwise it holds only the borrows in it.
    pub is_borrowed: bool,
    /// Whether a reference in the result can lead to where another borrow of the part is stored.
    pub is_behind: bool,
}

/// An input that can borrow from an earlier one, because the default of its parameter does.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DefaultBorrow {
    /// The position of the input that holds the borrow.
    pub holder: u32,
    /// The position of the borrowed input.
    pub lender: u32,
}

impl<'body> BorrowRules<'body> {
    /// Returns what a call can change, by the declaration of its callee.
    pub(in crate::flow) fn call_writes(&self, call: &MirOperationKind) -> WriteSet {
        (self.declared)(call)
            .and_then(|declared| declared.writes.clone())
            .unwrap_or_else(WriteSet::anything)
    }

    /// Returns the ways to the parts of inputs that the declarations of the body and of its calls name. The body itself
    /// may not name such a part, and a proof has to know that it changed.
    pub(in crate::flow) fn named_projections(&self) -> impl Iterator<Item = &'body MirProjection> {
        let calls = self.call_parts.iter().flat_map(|(_, parts)| parts);
        let parts = self.body_parts.iter().chain(calls).map(|part| &part.path);

        parts
            .chain(self.body_stored.iter().map(|stored| &stored.part.path))
            .flat_map(|path| {
                let selected = path.selected.iter().filter_map(|step| match step {
                    PlacedStep::Part(projection) => Some(projection),
                    PlacedStep::Element { .. } | PlacedStep::Range { .. } => None,
                });

                path.way.iter().chain(selected)
            })
    }
}

impl BorrowRules<'static> {
    /// The rules for a body that does nothing, so that nobody asks about its types and callees.
    pub const EMPTY_BODY: Self = Self {
        carries_borrows: &|_| false,
        carries_references: &|_| false,
        names_borrows: &|_| false,
        leads_to_borrows: &|_| false,
        changes_targets: &|_| false,
        stores_behind_target: &|_| false,
        stores_named: &|_| false,
        stores_known: &|_| false,
        holds_several: &|_| false,
        stores_deeper: &|_| false,
        hidden_inputs: &[],
        guards_borrows: &|_| false,
        changes_shared: &|_| false,
        takes_shared: &|_| false,
        gives_mutable: &|_| false,
        shares_open_storage: &|_| false,
        leads_to_changes: &|_| false,
        changes_borrowed: &|_| false,
        raw_pointer_target: &|_| None,
        leads_to_pointers: &|_| false,
        leads_to_raw_borrows: &|_| false,
        can_have_requirements: &|_| false,
        borrowing_parts: &BTreeMap::new(),
        declared: &|_| None,
        viewed_receiver: &|_| None,
        kept_parts: &|_, _| None,
        shared_changes: &|_| None,
        defaults: &BTreeMap::new(),
        default_borrows: &[],
        end_changes: &|_| EndChanges::Nothing,
        end_reads: &|_| false,
        stays_on_thread: &|_| false,
        contents_stay_on_thread: &|_| false,
        body: None,
        call_parts: &[],
        body_parts: &[],
        call_stored: &[],
        body_stored: &[],
        body_statics: &[],
        changed_statics: &[],
        call_statics: &[],
        outside: &BTreeMap::new(),
    };
}

/// A part of an input whose path is a way into the input's target, with the types in the body.
pub type PlacedPart = InputPart<PlacedPath>;

/// A part of a static that a declaration names.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PlacedStatic {
    /// The storage of the body for the static.
    pub storage: MirStorageId,
    /// The way from that storage.
    pub path: PlacedPath,
    /// The kind of borrow of the part that a result can keep. Without one, the part is what a call can change.
    pub borrow: Option<BorrowKind>,
}

/// The way to a part of an input or of a static.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PlacedPath {
    /// The projections to the part, or to the elements that hold it.
    pub way: Box<[MirProjection]>,
    /// The steps from the elements on, when the part lies in only some of them.
    pub selected: Box<[PlacedStep]>,
}

impl PlacedPath {
    /// Returns the types of what the steps lead to.
    pub fn types(&self) -> impl Iterator<Item = TypeId> {
        let selected = self.selected.iter().map(|step| match step {
            PlacedStep::Element { element, .. } => *element,
            PlacedStep::Range { elements, .. } => *elements,
            PlacedStep::Part(projection) => projection.result_type(),
        });

        self.way.iter().map(MirProjection::result_type).chain(selected)
    }
}

/// A step that selects some elements, or a step from there.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PlacedStep {
    /// The element at an index of a sequence of type `sequence`.
    Element {
        /// The index.
        index: ElementBound,
        /// The type of the sequence.
        sequence: TypeId,
        /// The type of the element.
        element: TypeId,
    },
    /// The elements between two bounds, where a missing one reaches to that side of the sequence.
    Range {
        /// The first element.
        start: Option<ElementBound>,
        /// The element after the last one.
        end: Option<ElementBound>,
        /// The type of a slice of the elements.
        elements: TypeId,
    },
    /// A part of an element.
    Part(MirProjection),
}

/// An index or a bound of a range that a declaration names. It has the value from the entry of a call.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ElementBound {
    /// A literal.
    Literal(u64),
    /// What a part of an input holds.
    Input {
        /// The position of the input.
        position: u32,
        /// The projections into the input's target.
        way: Box<[MirProjection]>,
    },
    /// A value that the check of a body has no name for.
    Unnamed,
}
