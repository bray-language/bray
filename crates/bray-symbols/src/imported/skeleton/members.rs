use std::hash::{Hash, Hasher};
use std::sync::OnceLock;

use crate::collection::SymbolTable;
use crate::{AnySymbolId, MemberEntry, MemberLookupIndex, MemberValidity};

use super::surfaces::ImportedSurfaces;

/// What each imported symbol contains, with an index of the names for every owner that a lookup asked for.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(crate) struct ImportedMembers {
    owners: SymbolTable<OwnedMembers>,
}

/// The index is a memo of the children and the surfaces, so it takes no part in comparisons.
#[derive(Clone, Debug, Default)]
struct OwnedMembers {
    children: Vec<AnySymbolId>,
    names: OnceLock<MemberLookupIndex<AnySymbolId>>,
}

impl Eq for OwnedMembers {}

impl PartialEq for OwnedMembers {
    fn eq(&self, other: &Self) -> bool {
        self.children == other.children
    }
}

impl Hash for OwnedMembers {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.children.hash(state);
    }
}

impl ImportedMembers {
    /// Takes the children of each symbol in the order in which their interface lists them.
    pub(super) fn new(children: SymbolTable<Vec<AnySymbolId>>) -> Self {
        let owners = children.map(|children| OwnedMembers { children, names: OnceLock::new() });

        Self { owners }
    }

    /// Returns the named members of a symbol in `surfaces`, or `None` if it contains nothing.
    pub(super) fn of(
        &self,
        owner: AnySymbolId,
        surfaces: &ImportedSurfaces,
    ) -> Option<&MemberLookupIndex<AnySymbolId>> {
        let members = self
            .owners
            .get(owner.symbol_id())
            .filter(|members| !members.children.is_empty())?;

        Some(members.names.get_or_init(|| {
            let entries = members.children.iter().filter_map(|member| {
                let identity = surfaces.identity(*member)?;

                // The name is Arc-backed.
                Some(MemberEntry::new(
                    *member,
                    identity.name()?.clone(),
                    identity.visibility(),
                    MemberValidity::Valid,
                ))
            });

            MemberLookupIndex::new(entries).expect("validated imported relationships must contain distinct members")
        }))
    }
}
