use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::ToolchainKey;

/// Explicit immutable standard library bundle root selected by a compiler host.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct StandardLibraryRoot {
    path: Arc<Path>,
    required_key: Option<ToolchainKey>,
}

impl StandardLibraryRoot {
    /// Creates a root only from an absolute host path. A released compiler accepts only the official library in it.
    pub fn try_new(path: impl Into<PathBuf>) -> Option<Self> {
        let path = path.into();

        if !path.is_absolute() {
            return None;
        }

        Some(Self {
            path: Arc::from(path),
            required_key: ToolchainKey::required(false),
        })
    }

    /// Selects the key that must have signed the bundle, or none to accept every bundle.
    pub const fn with_required_key(mut self, required_key: Option<ToolchainKey>) -> Self {
        self.required_key = required_key;

        self
    }

    /// Returns the key that must have signed the bundle.
    pub const fn required_key(&self) -> Option<ToolchainKey> {
        self.required_key
    }

    /// Returns the exact configured bundle root.
    pub fn path(&self) -> &Path {
        &self.path
    }
}
