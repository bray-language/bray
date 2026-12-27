use std::sync::Arc;

use super::contracts::{PlannedBorrowCapability, StorageAlternative};
use super::model::ResolvedStorageAccess;
use crate::{BoundUnitId, StorageAccess, StorageIdentity, StorageIdentityId, StoragePath};
use bray_base::shared_slice;

pub(super) fn resolve_accesses(
    unit: BoundUnitId,
    identities: &[StorageIdentity],
    accesses: &[StorageAccess],
    alternatives: &[StorageAlternative],
    capabilities: &[PlannedBorrowCapability],
) -> Vec<Option<ResolvedStorageAccess>> {
    let mut resolved = Vec::with_capacity(accesses.len());

    for access in accesses {
        if access.is_recovered() {
            resolved.push(None);

            continue;
        }

        let current = match access.root() {
            crate::StorageAccessRoot::Storage(root)
            | crate::StorageAccessRoot::OwnedIndirection { storage: root, .. } => {
                resolve_storage_access(unit, access, root, identities, alternatives, &resolved)
            }
            crate::StorageAccessRoot::Recovery(_) => None,
            borrow @ (crate::StorageAccessRoot::Borrow(_) | crate::StorageAccessRoot::BorrowedStorage { .. }) => {
                resolve_borrowed_access(unit, access, borrow, capabilities, &resolved)
            }
        };

        resolved.push(current);
    }

    resolved
}

fn resolve_borrowed_access(
    unit: BoundUnitId,
    access: &StorageAccess,
    root: crate::StorageAccessRoot,
    capabilities: &[PlannedBorrowCapability],
    resolved: &[Option<ResolvedStorageAccess>],
) -> Option<ResolvedStorageAccess> {
    let capability = root.borrow_capability()?;
    let retained = root.retained_borrow_storage();

    if capability.unit() != unit {
        return None;
    }

    let capability = capabilities.get(capability.storage_index()?)?;

    if capability.is_recovered() || capability.access().unit() != unit {
        return None;
    }

    let inherited = resolved.get(capability.access().storage_index()?)?.as_ref()?;

    let (logical, reached) = match retained {
        None => (
            projected(&inherited.logical, access),
            inherited
                .reached
                .as_deref()
                .map(|paths| shared_slice(paths.iter().map(|path| projected(path, access)))),
        ),
        Some(root) => (
            StoragePath {
                root,
                projections: Arc::clone(access.projections_shared()),
            },
            // The paths and their projections are shared.
            Some(
                inherited
                    .reached
                    .clone()
                    .unwrap_or_else(|| Arc::from([inherited.logical.clone()])),
            ),
        ),
    };

    Some(ResolvedStorageAccess { logical, reached, reference: None })
}

/// Returns the path of the place that the access names in the place at `path`.
fn projected(path: &StoragePath, access: &StorageAccess) -> StoragePath {
    let projections = if path.projections.is_empty() {
        Arc::clone(access.projections_shared())
    } else if access.projections().is_empty() {
        Arc::clone(&path.projections)
    } else {
        shared_slice(path.projections.iter().chain(access.projections()).copied())
    };

    StoragePath { root: path.root, projections }
}

fn resolve_storage_access(
    unit: BoundUnitId,
    access: &StorageAccess,
    root: StorageIdentityId,
    identities: &[StorageIdentity],
    alternatives: &[StorageAlternative],
    resolved: &[Option<ResolvedStorageAccess>],
) -> Option<ResolvedStorageAccess> {
    let identity = identities.get(root.storage_index()?)?;

    let logical = StoragePath {
        root,
        projections: Arc::clone(access.projections_shared()),
    };

    let reached = match identity {
        StorageIdentity::Alternative { alternative, .. } => {
            if alternative.unit() != unit {
                return None;
            }

            let alternative = alternatives.get(alternative.storage_index()?)?;

            let mut paths = Vec::new();

            for branch in alternative.accesses() {
                if branch.unit() != unit {
                    return None;
                }

                let branch = resolved.get(branch.storage_index()?)?.as_ref()?;

                paths.extend(branch.paths().iter().map(|path| projected(path, access)));
            }

            Some(paths.into())
        }
        _ => None,
    };

    Some(ResolvedStorageAccess { logical, reached, reference: None })
}
