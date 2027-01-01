use hashbrown::HashMap;
use std::sync::Arc;

use bray_symbols::{BorrowKind, TypeCondition, TypeId};

use crate::compilation::basic_types::BasicType;

/// What a type is searched for.
#[derive(Clone, Copy)]
pub(super) enum Content {
    /// A borrow in a value of a body, where a type parameter stands for any type. A raw pointer counts, because it can
    /// address what a call was lent.
    Borrow,
    /// A borrow in a value of a body, where a type parameter stands for any type, without raw pointers. A call can't
    /// change a raw pointer that it gets, and trusted claims follow the memory that it addresses.
    Reference,
    /// A place for a borrow that a callee makes. The callee knows nothing about the type that a type parameter stands
    /// for, so it can't put one there.
    LentBorrow,
    /// A place for a borrow that a callee makes, without raw pointers. Only trusted code gets a borrow back out of one.
    LentReference,
    /// A borrow or a raw pointer in the value that leads to what `targets` looks for. A type that only an implementation
    /// knows can be one.
    Behind,
    /// A future or a task, whose completion value is there only later.
    Completion,
    /// A mutable borrow of something that can contain a borrow, so code can store one there.
    StoredBorrow,
    /// A mutable borrow of something that has a place for a borrow whatever its type parameters stand for.
    StoredLentBorrow,
    /// A mutable borrow that the type itself shows, of something that can contain a borrow. The borrows of a type that
    /// the declaration doesn't know don't count.
    ShownStore,
    /// A callable, in the value or behind it. The code that it runs can know the types that type parameters stand for.
    Callable,
    /// A part whose type the body doesn't know.
    UnknownPart,
    /// A part whose type the body doesn't know, or a raw pointer in the value.
    UnknownPartOrPointer,
    /// A mutable borrow, so code that gets the value can change what the value leads to.
    MutableBorrow,
    /// A place for a borrow or a raw pointer in the value through which code can change what it leads to: a mutable borrow,
    /// a raw pointer, or a shared borrow or shared memory of a type that `targets` finds changes in. A type that the body
    /// doesn't know can be one.
    ChangingBorrow {
        /// Whether raw pointers and the addresses of shared memory count.
        pointers: bool,
    },
    /// Code from elsewhere that may make a value of a type that the body doesn't know, in the value or behind it.
    OutsideCode,
    /// A callable whose result can contain a borrow, in the value or behind it.
    BorrowingCallable,
    /// A raw pointer, in the value or behind it. Other code can do anything with the memory that it leads to. A search
    /// with `targets` finds only pointers to memory that can hold what they look for.
    RawPointer {
        /// Whether a pointer counts that only a shared borrow leads to.
        behind_shared: bool,
    },
    /// A place for a borrow of this kind and target, in the value or behind a mutable borrow in it. A shared borrow is
    /// also a place for a mutable one, and a raw pointer to the target is one for both.
    Place {
        kind: BorrowKind,
        target: TypeId,
        /// Whether raw pointers count. Only trusted code gets a borrow back out of one.
        pointers: bool,
    },
    /// A place for a borrow of this type or of a part of it, in the value or behind a mutable borrow in it.
    PartPlace {
        of: TypeId,
    },
    /// A mutable borrow that leads to a place that `targets` looks for, so code that gets the value can store a borrow
    /// there.
    ChangeablePlace,
    /// A place for a shared borrow or a raw pointer, in the value or behind a mutable borrow in it.
    SharedPlace,
    /// Anything through which code that gets only a shared borrow of the value could get a mutable one: a mutable borrow, a
    /// raw pointer, or atomic or guarded storage, in the value or behind any borrow in it.
    MutableAccess,
    /// Guarded storage whose content has what `targets` looks for, in the value or behind any borrow in it. Code that
    /// gets the value can change the content even behind a shared borrow.
    Guarded {
        /// Whether a type that the body doesn't know can have such storage.
        unknown: bool,
    },
    /// Atomic or guarded storage, in the value or behind any borrow in it. Code that gets only a shared borrow of the
    /// value can still change it.
    SharedChange,
    /// Atomic or guarded storage in the value itself.
    OpenStorage,
    /// A shared borrow that leads to what `targets` looks for, in the value or behind an exclusive borrow in it.
    Shared,
    /// A value of this type, in the value or where code that gets the value can write. Any two instances of a generic
    /// struct count as the same one.
    Whole {
        ty: TypeId,
        /// Whether a value of a type that the body doesn't know can hold a borrow that the body makes.
        unknown_takes_borrows: bool,
    },
}

impl Content {
    /// Whether a search finds only borrows, raw pointers, futures and tasks, which no self-contained type holds.
    pub(super) const fn is_absent_from_self_contained(self) -> bool {
        matches!(
            self,
            Self::Borrow
                | Self::Reference
                | Self::LentBorrow
                | Self::LentReference
                | Self::Behind
                | Self::Completion
                | Self::StoredBorrow
                | Self::StoredLentBorrow
                | Self::ShownStore
                | Self::MutableBorrow
                | Self::RawPointer { .. }
                | Self::Shared
                | Self::SharedPlace
                | Self::PartPlace { .. }
        )
    }

    /// Whether a type that the body doesn't know can contain what a search looks for. `is_parameter` tells whether it is a
    /// type parameter of a declaration.
    pub(super) fn may_be_in_unknown_type(self, is_parameter: bool) -> bool {
        match self {
            Self::SharedChange
            | Self::OpenStorage
            | Self::UnknownPart
            | Self::UnknownPartOrPointer
            | Self::ChangingBorrow { .. }
            | Self::Borrow
            | Self::Reference
            | Self::MutableBorrow
            | Self::StoredBorrow
            | Self::Shared
            | Self::SharedPlace
            | Self::MutableAccess
            | Self::PartPlace { .. }
            | Self::RawPointer { .. } => true,
            Self::LentBorrow
            | Self::LentReference
            | Self::StoredLentBorrow
            | Self::ShownStore
            | Self::Completion
            | Self::OutsideCode
            | Self::BorrowingCallable
            | Self::Callable
            | Self::Place { .. }
            | Self::ChangeablePlace
            | Self::Guarded { unknown: false } => false,
            Self::Behind => !is_parameter,
            Self::Whole { unknown_takes_borrows, .. } => unknown_takes_borrows,
            Self::Guarded { unknown: true } => {
                unreachable!("guarded storage in an open type is the type's own answer")
            }
        }
    }

    /// Whether a search looks at what a basic type owns in memory instead of at the address of that memory.
    pub(super) fn looks_into_owned_memory(self, basic: BasicType) -> bool {
        basic.owns_address()
            && match self {
                // Others can reach shared memory too, so its address leads to what they can borrow.
                Self::Borrow => !basic.shares_content,
                // Nobody lends memory that a value owns, so a pointer to it addresses no lent borrow.
                Self::LentBorrow
                | Self::LentReference
                | Self::Behind
                | Self::UnknownPart
                | Self::UnknownPartOrPointer
                | Self::ChangingBorrow { .. }
                | Self::SharedPlace
                | Self::Place { .. }
                | Self::PartPlace { .. } => true,
                Self::MutableAccess => !basic.shares_content,
                _ => false,
            }
    }
}

/// Which types can contain something. A type whose structure isn't known here, such as a trait view or an opaque
/// foreign type, can.
#[derive(Clone)]
pub(in crate::compilation::lowering) struct TypeContents {
    pub(super) types: HashMap<TypeId, bool>,
    pub(super) content: Content,
    /// What a search looks for in other types. A search behind borrows looks there. The others ask which types behind a
    /// mutable borrow can take in a borrow, or can do so in guarded storage.
    pub(super) targets: Option<Box<TypeContents>>,
    /// Which types behind any borrow have guarded storage that can take in a borrow.
    pub(super) guarded: Option<Box<TypeContents>>,
    /// The conditions that the declarations around a body state about types that the body doesn't know.
    pub(super) premises: Arc<[(TypeCondition, TypeId)]>,
}

impl TypeContents {
    /// Returns the same search for a body whose declarations state these conditions. A type that they say is
    /// self-contained holds no borrow.
    pub(in crate::compilation::lowering) fn with_premises(self, premises: &Arc<[(TypeCondition, TypeId)]>) -> Self {
        let within = |search: Option<Box<Self>>| search.map(|search| Box::new(search.with_premises(premises)));

        Self {
            targets: within(self.targets),
            guarded: within(self.guarded),
            premises: Arc::clone(premises),
            ..self
        }
    }

    /// Answers whether a value of a body can contain a borrow.
    pub(in crate::compilation::lowering) fn borrows() -> Self {
        Self::of(Content::Borrow)
    }

    /// Answers whether a value of a body can contain a borrow that isn't a raw pointer.
    pub(in crate::compilation::lowering) fn references() -> Self {
        Self::of(Content::Reference)
    }

    /// Answers whether a type has a place for a borrow whatever its type parameters stand for.
    pub(in crate::compilation::lowering) fn places() -> Self {
        Self::of(Content::LentBorrow)
    }

    /// Answers whether a type has a place for a borrow, without raw pointers, whatever its type parameters stand for.
    pub(in crate::compilation::lowering) fn reference_places() -> Self {
        Self::of(Content::LentReference)
    }

    /// Answers whether a reference in a value leads to a place for a borrow, without raw pointers, whatever the type
    /// parameters stand for.
    pub(in crate::compilation::lowering) fn places_behind() -> Self {
        Self::behind(Self::reference_places())
    }

    /// Answers whether a reference in a value leads to a place for a borrow of a kind and target type, without raw
    /// pointers.
    pub(in crate::compilation::lowering) fn place_behind(kind: BorrowKind, target: TypeId) -> Self {
        Self::behind(Self::reference_place(kind, target))
    }

    /// Answers whether a value has a place for a borrow of a kind and target type, in it or behind its mutable borrows,
    /// without raw pointers.
    pub(in crate::compilation::lowering) fn reference_place(kind: BorrowKind, target: TypeId) -> Self {
        Self::of(Content::Place { kind, target, pointers: false })
    }

    /// Answers whether a reference in a value leads to a part whose type the body doesn't know.
    pub(in crate::compilation::lowering) fn unknown_parts_behind() -> Self {
        Self::behind(Self::unknown_parts())
    }

    /// Answers whether a reference in a value leads to a place for a borrow of a type or of a part of it.
    pub(in crate::compilation::lowering) fn part_place_behind(of: TypeId) -> Self {
        Self::behind(Self::of(Content::PartPlace { of }))
    }

    fn behind(targets: Self) -> Self {
        Self {
            targets: Some(Box::new(targets)),
            ..Self::of(Content::Behind)
        }
    }

    /// Answers whether a value can contain a future or a task, whose completion value is there only later.
    pub(in crate::compilation::lowering) fn completions() -> Self {
        Self::of(Content::Completion)
    }

    /// Answers whether a value leads to code that may know what a type parameter stands for.
    pub(in crate::compilation::lowering) fn outside_code() -> Self {
        Self::of(Content::OutsideCode)
    }

    /// Answers whether a value leads to a callable whose result can contain a borrow.
    pub(in crate::compilation::lowering) fn borrowing_callables() -> Self {
        Self::of(Content::BorrowingCallable)
    }

    /// Answers whether a value leads to raw memory.
    pub(in crate::compilation::lowering) fn raw_pointers() -> Self {
        Self::of(Content::RawPointer { behind_shared: true })
    }

    /// Answers whether a value leads to raw memory through more than shared borrows.
    pub(in crate::compilation::lowering) fn unshared_raw_pointers() -> Self {
        Self::of(Content::RawPointer { behind_shared: false })
    }

    /// Answers whether a value leads to raw memory that can hold a borrow.
    pub(in crate::compilation::lowering) fn raw_borrows() -> Self {
        Self {
            targets: Some(Box::new(Self::borrows())),
            ..Self::raw_pointers()
        }
    }

    /// Answers whether code that gets a value can change what the value leads to.
    pub(in crate::compilation::lowering) fn mutable_borrows() -> Self {
        Self::of(Content::MutableBorrow)
    }

    /// Answers whether a value has a place for a borrow or a raw pointer through which code can change what it leads to.
    pub(in crate::compilation::lowering) fn changing_borrows() -> Self {
        Self {
            targets: Some(Box::new(Self::shared_changes())),
            ..Self::of(Content::ChangingBorrow { pointers: true })
        }
    }

    /// Answers whether a value has a place for a borrow through which code can change what it leads to, without raw
    /// pointers.
    pub(in crate::compilation::lowering) fn changing_references() -> Self {
        Self {
            targets: Some(Box::new(Self::shared_changes())),
            ..Self::of(Content::ChangingBorrow { pointers: false })
        }
    }

    /// Answers whether code that gets a value can store a borrow in what the value leads to.
    pub(in crate::compilation::lowering) fn stored_borrows() -> Self {
        Self::changing(Content::StoredBorrow, Self::borrows())
    }

    /// Answers whether code that gets a value can store a borrow behind a borrow that the type of the value shows.
    pub(in crate::compilation::lowering) fn shown_stores() -> Self {
        Self::changing(Content::ShownStore, Self::borrows())
    }

    /// Answers whether a borrow in a value leads to a value with borrows that code can store a borrow behind.
    pub(in crate::compilation::lowering) fn deeper_stores() -> Self {
        Self::behind(Self::shown_stores())
    }

    /// Answers whether a value leads to a callable.
    pub(in crate::compilation::lowering) fn callables() -> Self {
        Self::of(Content::Callable)
    }

    /// Answers whether code that gets a value has a place to store a borrow in what the value leads to, whatever the
    /// type parameters in its type stand for.
    pub(in crate::compilation::lowering) fn stored_places() -> Self {
        Self::changing(Content::StoredLentBorrow, Self::places())
    }

    /// Answers whether a value has a place for a borrow of a kind and target type, in it or behind its mutable borrows.
    pub(in crate::compilation::lowering) fn place(kind: BorrowKind, target: TypeId) -> Self {
        Self::of(Content::Place { kind, target, pointers: true })
    }

    /// Answers whether code that gets a value can store a borrow of a kind and target type behind a mutable borrow in it.
    pub(in crate::compilation::lowering) fn changeable_place(kind: BorrowKind, target: TypeId) -> Self {
        Self::changing(Content::ChangeablePlace, Self::place(kind, target))
    }

    /// Answers whether a value has a place for a shared borrow, in it or behind its mutable borrows.
    pub(in crate::compilation::lowering) fn shared_places() -> Self {
        Self::of(Content::SharedPlace)
    }

    /// Answers whether code that gets only a shared borrow of a value could get a mutable borrow through it.
    pub(in crate::compilation::lowering) fn mutable_access() -> Self {
        Self::of(Content::MutableAccess)
    }

    /// Answers whether code that gets only a shared borrow of a value can change it.
    pub(in crate::compilation::lowering) fn shared_changes() -> Self {
        Self::of(Content::SharedChange)
    }

    /// Answers whether a value has storage of its own that can change behind a shared borrow.
    pub(in crate::compilation::lowering) fn open_storage() -> Self {
        Self::of(Content::OpenStorage)
    }

    /// Answers whether a value leads to atomic or guarded storage behind a shared borrow.
    pub(in crate::compilation::lowering) fn shared_open_storage() -> Self {
        Self {
            targets: Some(Box::new(Self::shared_changes())),
            ..Self::of(Content::Shared)
        }
    }

    /// Answers whether a value has guarded storage that can take in a borrow, in it or behind any borrow in it.
    pub(in crate::compilation::lowering) fn guarded_borrows() -> Self {
        Self::guarded(Self::borrows())
    }

    /// Answers whether a type itself shows guarded storage that can take in a borrow, in a value of the type or behind any
    /// borrow in it.
    pub(in crate::compilation::lowering) fn shown_guards() -> Self {
        Self {
            content: Content::Guarded { unknown: false },
            ..Self::guarded_borrows()
        }
    }

    /// Answers whether code that gets a value can store a borrow behind a borrow that the type of the value shows, without
    /// counting guarded storage in types that the declaration doesn't know.
    pub(in crate::compilation::lowering) fn wholly_shown_stores() -> Self {
        Self {
            guarded: Some(Box::new(Self::shown_guards())),
            ..Self::shown_stores()
        }
    }

    /// A search for what code can change behind the borrows in a value: through a mutable borrow, or in guarded storage
    /// behind any borrow.
    fn changing(content: Content, targets: Self) -> Self {
        Self {
            targets: Some(Box::new(targets.clone())),
            guarded: Some(Box::new(Self::guarded(targets))),
            ..Self::of(content)
        }
    }

    fn guarded(targets: Self) -> Self {
        Self {
            targets: Some(Box::new(targets)),
            ..Self::of(Content::Guarded { unknown: true })
        }
    }

    /// Answers whether a part of a value has a type that the body doesn't know.
    pub(in crate::compilation::lowering) fn unknown_parts() -> Self {
        Self::of(Content::UnknownPart)
    }

    /// Answers whether a part of a value has a type that the body doesn't know, or is a raw pointer.
    pub(in crate::compilation::lowering) fn unknown_parts_or_pointers() -> Self {
        Self::of(Content::UnknownPartOrPointer)
    }

    /// Answers whether code that gets a value can replace a struct of a type as a whole.
    pub(in crate::compilation::lowering) fn whole(ty: TypeId, unknown_takes_borrows: bool) -> Self {
        Self::of(Content::Whole { ty, unknown_takes_borrows })
    }

    fn of(content: Content) -> Self {
        Self {
            types: HashMap::new(),
            content,
            targets: None,
            guarded: None,
            premises: Arc::new([]),
        }
    }

    /// Returns whether both give the same answer for every type that both know.
    pub(in crate::compilation::lowering) fn agrees_with(&self, other: &Self) -> bool {
        self.types
            .iter()
            .all(|(ty, contains)| other.types.get(ty).is_none_or(|other| other == contains))
    }

    /// Returns the types with a positive answer, among those that were asked about before.
    pub(in crate::compilation::lowering) fn containing(&self) -> impl Iterator<Item = TypeId> {
        self.types.iter().filter(|(_, contains)| **contains).map(|(ty, _)| *ty)
    }

    /// Returns every type that was asked about before.
    pub(in crate::compilation::lowering) fn asked(&self) -> impl Iterator<Item = TypeId> {
        self.types.keys().copied()
    }

    /// Returns the search for what code can change behind a shared borrow.
    pub(super) fn changed_targets(&mut self) -> &mut Self {
        self.targets.as_mut().expect("a search for changes looks behind shared borrows")
    }

    /// Returns the answer for a type that was asked about before.
    pub(in crate::compilation::lowering) fn known(&self, ty: TypeId) -> bool {
        self.types[&ty]
    }
}
