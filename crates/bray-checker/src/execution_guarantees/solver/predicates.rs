use std::collections::{BTreeMap, BTreeSet};

use bray_compiler_known::{CompilerKnownDeclarationKey, ImplementationHook};
use bray_symbols::{AnySymbolId, AvailableCompilerKnownSymbols, PredicateDefinitionSymbolId, PredicateSymbolId};

/// What can make a trusted predicate about raw memory false.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) enum Dependence {
    /// Nothing, because it speaks of the pointers alone.
    Nothing,
    /// The end of the memory.
    Memory,
    /// The end of the memory, and a change of which values the memory holds.
    Contents,
    /// The end of the memory, and a value in it that needs cleanup.
    Cleanup,
}

pub(super) fn declaration_key(name: &str) -> CompilerKnownDeclarationKey {
    CompilerKnownDeclarationKey::try_new(name)
        .expect("the key of a declaration of the language is valid")
}

/// One of the language's own predicates about raw memory.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) struct MemoryPredicate {
    pub(crate) dependence: Dependence,
    pub(crate) reach: Reach,
    /// Whether the predicate says who owns the memory. Only its owner can end it.
    pub(crate) is_ownership: bool,
}

/// Which values from a pointer on a predicate about raw memory speaks of.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) enum Reach {
    /// Values that only the predicate itself knows.
    Other,
    /// The one value at its first argument. `counted` says the same of as many values as a count says.
    One {
        counted: Option<PredicateDefinitionSymbolId>,
    },
    /// Its first argument and every pointer a whole number of elements after it, as alignment does.
    Strided,
    /// As many values from its first argument on as its second argument says. Evidence about them is evidence about
    /// fewer of them too.
    Counted,
    /// Two ranges of values, each a pointer and a count, that share no value.
    Apart,
}

/// The language's own predicates on one target.
#[derive(Clone, Debug, Default, Eq, Ord, PartialEq, PartialOrd)]
pub struct LanguagePredicates {
    /// The predicates about raw memory and device memory.
    memory: BTreeMap<PredicateDefinitionSymbolId, MemoryPredicate>,
    /// The other predicates. None of them speaks of a value apart from the storage it names.
    built_in: BTreeSet<PredicateDefinitionSymbolId>,
    /// The predicate that says that two places name the same storage.
    pub(crate) same_storage: Option<PredicateDefinitionSymbolId>,
}

impl LanguagePredicates {
    /// Finds the predicates among the declarations of the language.
    pub fn new(known: &AvailableCompilerKnownSymbols) -> Self {
        use Dependence::{Cleanup, Contents, Memory, Nothing};

        let predicates = [
            ("AlignedFor", Nothing),
            ("DeviceAlignedFor", Nothing),
            ("NonOverlapping", Nothing),
            // A changed storage is another value.
            ("UninitInitialized", Nothing),
            ("CallableAddressValid", Memory),
            ("ValidRead", Memory),
            ("ValidWrite", Memory),
            ("DeviceValidRead", Memory),
            ("DeviceValidWrite", Memory),
            ("OwnedAllocation", Memory),
            ("SoleOwnership", Memory),
            ("SharedAccess", Memory),
            ("SharedOwnership", Memory),
            ("SameAllocation", Memory),
            ("SharedAliasValid", Memory),
            ("ExclusiveAliasValid", Memory),
            ("EpochCurrent", Memory),
            ("SynchronizedAccess", Memory),
            ("MovementStable", Memory),
            ("FinalizationPending", Memory),
            ("InitializedAs", Contents),
            ("DeviceInitializedAs", Contents),
            ("InitializedRangeAs", Contents),
            ("NulTerminatedRead", Contents),
            ("WideNulTerminatedRead", Contents),
            ("CleanupResolved", Cleanup),
        ];

        // A predicate that the target leaves out can still be named, as the device ones are.
        let declared = |name| {
            known
                .provider()
                .declaration_symbol::<PredicateSymbolId>(&declaration_key(name))
                .map(PredicateDefinitionSymbolId::from)
        };

        let memory = predicates.into_iter().filter_map(|(name, dependence)| {
            let predicate = declared(name)?;

            let reach = match name {
                "InitializedAs" => Reach::One { counted: declared("InitializedRangeAs") },
                "DeviceInitializedAs" => Reach::One { counted: None },
                "AlignedFor" => Reach::Strided,
                "ValidRead"
                | "ValidWrite"
                | "DeviceValidRead"
                | "DeviceValidWrite"
                | "InitializedRangeAs"
                | "SharedAliasValid"
                | "ExclusiveAliasValid"
                | "EpochCurrent"
                | "SynchronizedAccess"
                | "MovementStable"
                | "FinalizationPending"
                | "CleanupResolved" => Reach::Counted,
                "NonOverlapping" => Reach::Apart,
                _ => Reach::Other,
            };

            Some((
                predicate,
                MemoryPredicate {
                    dependence,
                    reach,
                    is_ownership: matches!(name, "OwnedAllocation" | "SoleOwnership"),
                },
            ))
        });

        let built_in = known.declarations().iter().filter_map(|symbol| match symbol {
            AnySymbolId::Predicate(predicate) => Some(PredicateDefinitionSymbolId::from(*predicate)),
            _ => None,
        });

        Self {
            memory: memory.collect(),
            built_in: built_in.collect(),
            same_storage: known
                .implementation_symbols::<PredicateSymbolId>(ImplementationHook::SameStorageCondition)
                .next()
                .map(PredicateDefinitionSymbolId::from),
        }
    }

    /// Whether a predicate is one of the language's own.
    pub(crate) fn is_built_in(&self, predicate: PredicateDefinitionSymbolId) -> bool {
        self.memory.contains_key(&predicate) || self.built_in.contains(&predicate)
    }

    /// Returns a predicate about raw memory, when it is one of the language's own.
    pub(crate) fn memory_predicate(&self, predicate: PredicateDefinitionSymbolId) -> Option<MemoryPredicate> {
        self.memory.get(&predicate).copied()
    }

    /// Returns the predicate that says of a number of values what a predicate says of one, or else the predicate itself.
    pub(crate) fn claim(&self, predicate: PredicateDefinitionSymbolId) -> PredicateDefinitionSymbolId {
        match self.memory_predicate(predicate) {
            Some(known) => match known.reach {
                Reach::One { counted: Some(counted) } => counted,
                _ => predicate,
            },
            None => predicate,
        }
    }
}
