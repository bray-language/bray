use std::collections::BTreeSet;

use bray_symbols::{
    ConstantTermData, GenericParameterSymbolId, SemanticReference, SemanticValueStore, TypeData, TypeId,
};

use super::SemanticUnifier;

/// Returns the generic parameters that some types and constants name.
pub(in crate::compilation::overlap) fn named_parameters(
    roots: impl IntoIterator<Item = SemanticReference>,
    values: &SemanticValueStore,
) -> Vec<GenericParameterSymbolId> {
    let mut pending = Vec::from_iter(roots);
    let mut visited = BTreeSet::new();
    let mut parameters = BTreeSet::new();

    while let Some(reference) = pending.pop() {
        if !visited.insert(reference.clone()) {
            continue;
        }

        match &reference {
            SemanticReference::Type(ty) => {
                if let TypeData::TypeParameter(parameter) = values.type_data(*ty) {
                    parameters.insert(GenericParameterSymbolId::Type(*parameter));
                }
            }
            SemanticReference::ConstantTerm(term) => {
                if let ConstantTermData::Parameter(parameter) = values.constant_term_data(*term) {
                    parameters.insert(GenericParameterSymbolId::Const(*parameter));
                }
            }
            _ => {}
        }

        values.written_references(reference, |reference| pending.push(reference));
    }

    parameters.into_iter().collect()
}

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
