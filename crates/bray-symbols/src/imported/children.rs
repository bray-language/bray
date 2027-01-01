use std::sync::Arc;

use crate::{ImportedIdentitySurfaceError, ImportedSymbolIdentityInput, InterfaceSymbolId};

/// The symbols that each symbol of an interface contains, in the order of their places.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub(super) struct ImportedChildren {
    /// The children of all symbols, by the ID of the container and then by place.
    children: Arc<[InterfaceSymbolId]>,
    /// Where the children of each symbol end. They start where those of the previous symbol end.
    ends: Arc<[u32]>,
}

impl ImportedChildren {
    /// Puts each symbol at its place. The containers must be valid.
    pub(super) fn try_new(symbols: &[ImportedSymbolIdentityInput]) -> Result<Self, ImportedIdentitySurfaceError> {
        let mut ends = vec![0_u32; symbols.len()];

        for container in symbols.iter().filter_map(ImportedSymbolIdentityInput::container) {
            ends[index(container)] += 1;
        }

        let mut end = 0;

        for count in &mut ends {
            end += *count;

            *count = end;
        }

        let mut children = vec![None; end as usize];

        for symbol in symbols {
            let Some(container) = symbol.container() else {
                continue;
            };

            let place = children[range(&ends, index(container))]
                .get_mut(symbol.place() as usize)
                .filter(|place| place.is_none())
                .ok_or(ImportedIdentitySurfaceError::InvalidPlace { symbol: symbol.id(), place: symbol.place() })?;

            *place = Some(symbol.id());
        }

        let children = children
            .into_iter()
            .map(|child| child.expect("as many different places as children leave no place free"))
            .collect();

        Ok(Self { children, ends: ends.into() })
    }

    /// Returns the children of a symbol. A symbol outside the interface has none.
    pub(super) fn of(&self, container: InterfaceSymbolId) -> &[InterfaceSymbolId] {
        container
            .to_index()
            .filter(|index| *index < self.ends.len())
            .map_or(&[], |index| &self.children[range(&self.ends, index)])
    }
}

fn range(ends: &[u32], container: usize) -> std::ops::Range<usize> {
    let start = container.checked_sub(1).map_or(0, |previous| ends[previous]);

    start as usize..ends[container] as usize
}

fn index(symbol: InterfaceSymbolId) -> usize {
    symbol.to_index().expect("a validated symbol has an index")
}
