use std::collections::BTreeSet;

use crate::{GenericParameterSymbolId, SemanticReference};

use super::super::{ConstantTermData, TypeData};
use super::SemanticValueStore;

impl SemanticValueStore {
    /// Returns the generic parameters that some types and constants name.
    pub fn named_parameters(
        &self,
        roots: impl IntoIterator<Item = SemanticReference>,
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
                    if let TypeData::TypeParameter(parameter) = self.type_data(*ty) {
                        parameters.insert(GenericParameterSymbolId::Type(*parameter));
                    }
                }
                SemanticReference::ConstantTerm(term) => {
                    if let ConstantTermData::Parameter(parameter) = self.constant_term_data(*term) {
                        parameters.insert(GenericParameterSymbolId::Const(*parameter));
                    }
                }
                _ => {}
            }

            self.written_references(reference, |reference| pending.push(reference));
        }

        parameters.into_iter().collect()
    }
}
