//! Which types and storages can lead to a value with requirements.

use bray_ir::MirStorageId;
use bray_symbols::TypeId;
use hashbrown::{HashMap, HashSet};

use super::super::find::BodyPremises;

impl BodyPremises<'_> {
    /// Whether a value of a type has requirements itself or leads to a value of a type that has some.
    pub(super) fn leads_to_requirement(&self, ty: TypeId) -> bool {
        let leading = self.implied.leading.get_or_init(|| {
            let mut owners = HashMap::<_, Vec<_>>::new();

            for (owner, parts) in &self.groups.types().parts {
                for part in parts.values() {
                    owners.entry(*part).or_default().push(*owner);
                }
            }

            let mut leading = HashSet::new();
            let mut pending = self.clauses.types.keys().copied().collect::<Vec<_>>();

            while let Some(ty) = pending.pop() {
                if leading.insert(ty) {
                    pending.extend(owners.get(&ty).into_iter().flatten());
                }
            }

            leading
        });

        leading.contains(&self.constants.unborrowed_type(ty))
    }

    /// Returns the storages of the body that can lead to a value with requirements, and whether each can hold references.
    /// Every location of the body asks about all of them.
    pub(super) fn leading_storages(&self) -> &[(MirStorageId, bool)] {
        self.implied.leading_storages.get_or_init(|| {
            self.unit
                .storages_with_ids()
                // A pointer that lowering makes to reach a place stands for the place, and holds nothing of its own.
                .filter(|(_, storage)| storage.addresses().is_none() && self.leads_to_requirement(storage.ty()))
                .map(|(id, storage)| (id, self.terms.carries_references(storage.ty())))
                .collect()
        })
    }
}
