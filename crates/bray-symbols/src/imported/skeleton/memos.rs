use std::sync::OnceLock;

use crate::collection::{SymbolPositions, SymbolTable};
use crate::relationship::RelationshipIndex;
use crate::{AnySymbolId, MemberEntry, MemberLookupIndex, MemberValidity, SymbolId};

use super::records::ImportedRecord;
use super::surfaces::ImportedSurfaces;

/// What has been made so far from the surfaces of the packages. Most programs ask for a small part of it.
#[derive(Clone, Debug)]
pub(super) struct ImportedMemos {
    symbols: SymbolTable<SymbolMemo>,
}

#[derive(Clone, Debug, Default)]
struct SymbolMemo {
    record: OnceLock<ImportedRecord>,
    names: OnceLock<MemberLookupIndex<AnySymbolId>>,
}

/// A memo only repeats what the surfaces say, so it takes no part in comparisons.
impl PartialEq for ImportedMemos {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Eq for ImportedMemos {}

impl ImportedMemos {
    /// Makes room for `count` symbols.
    pub(super) fn new(count: usize) -> Self {
        let positions = SymbolPositions::Following(SymbolId::FIRST_IMPORTED);

        Self {
            symbols: SymbolTable::with_defaults(positions, count),
        }
    }

    /// Returns the record of a symbol, or `None` if no interface contains the symbol.
    pub(super) fn record(
        &self,
        symbol: SymbolId,
        surfaces: &ImportedSurfaces,
        relationships: &RelationshipIndex,
    ) -> Option<&ImportedRecord> {
        let memo = self.symbols.get(symbol)?;

        Some(memo.record.get_or_init(|| ImportedRecord::new(symbol, surfaces, relationships)))
    }

    /// Returns the named members of a symbol, or `None` if it contains nothing.
    pub(super) fn names(
        &self,
        owner: AnySymbolId,
        surfaces: &ImportedSurfaces,
        relationships: &RelationshipIndex,
    ) -> Option<&MemberLookupIndex<AnySymbolId>> {
        let children = relationships.children(owner);

        if children.is_empty() {
            return None;
        }

        let memo = self.symbols.get(owner.symbol_id())?;

        Some(memo.names.get_or_init(|| {
            let entries = children.iter().filter_map(|member| {
                let (_, identity) = surfaces.find(member.symbol_id())?;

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
