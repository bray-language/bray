use std::hash::{Hash, Hasher};
use std::sync::{Arc, OnceLock};

use crate::{ExternalSymbolKey, ImportedPackageIdentitySurface, ImportedSymbolIdentity};

/// The external keys of the symbols of one interface. Most programs ask for a small part of them, so each is made on
/// its first use.
#[derive(Clone, Debug)]
pub(super) struct ImportedKeys(Arc<[OnceLock<ExternalSymbolKey>]>);

impl ImportedKeys {
    /// Makes room for the keys of `count` symbols.
    pub(super) fn new(count: usize) -> Self {
        Self(std::iter::repeat_with(OnceLock::new).take(count).collect())
    }

    /// Returns the key of a symbol of a validated surface.
    pub(super) fn get(
        &self,
        symbol: &ImportedSymbolIdentity,
        surface: &ImportedPackageIdentitySurface,
    ) -> Option<&ExternalSymbolKey> {
        let key = self.0.get(symbol.id().to_index()?)?;

        Some(key.get_or_init(|| {
            // A key is Arc-backed, and it shares the text of the identity.
            let owner = symbol.container().and_then(|container| surface.key(container)).cloned();

            ExternalSymbolKey::new(owner, symbol.identity().clone())
                .expect("a validated surface contains each symbol in a container that can own it")
        }))
    }
}

/// The keys only repeat what the surface says, so they take no part in comparisons.
impl PartialEq for ImportedKeys {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Eq for ImportedKeys {}

impl Hash for ImportedKeys {
    fn hash<H: Hasher>(&self, _: &mut H) {}
}
