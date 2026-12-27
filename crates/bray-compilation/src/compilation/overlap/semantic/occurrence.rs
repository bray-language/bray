use std::collections::BTreeSet;

use bray_symbols::{SemanticReference, TypeData, TypeId};

use super::SemanticUnifier;

impl SemanticUnifier<'_> {
    /// Returns whether a type is or contains one that `matches`, also through the bindings of parameters and members.
    pub(super) fn contains(&self, root: TypeId, matches: impl Fn(TypeId) -> bool) -> bool {
        let mut pending = vec![SemanticReference::Type(root)];
        let mut visited = BTreeSet::new();

        while let Some(reference) = pending.pop() {
            if !visited.insert(reference.clone()) {
                continue;
            }

            match reference {
                SemanticReference::Type(ty) if matches(ty) => return true,
                // A member of an open type can be any type, so also one that makes a binding of that type to itself true.
                SemanticReference::Type(ty)
                    if matches!(self.values.type_data(ty), TypeData::TypeValuedMemberProjection { .. }) =>
                {
                    let followed = self.followed_type(ty);

                    if followed != ty {
                        pending.push(SemanticReference::Type(followed));
                    }
                }
                // A constant can mention a type without containing a value of that type.
                SemanticReference::ConstantTerm(_) => {}
                _ => {
                    if let SemanticReference::Type(ty) = reference {
                        pending.push(SemanticReference::Type(self.followed_type(ty)));
                    }

                    self.values.written_references(reference, |reference| pending.push(reference));
                }
            }
        }

        false
    }
}
