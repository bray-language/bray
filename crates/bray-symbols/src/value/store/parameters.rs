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

    /// Whether a type or generic arguments are written without a constant expression or a member of a type parameter, so
    /// that they have a value whatever stands for the parameters in them.
    pub fn always_has_value(&self, root: SemanticReference) -> bool {
        let mut pending = vec![root];
        let mut visited = BTreeSet::new();

        while let Some(reference) = pending.pop() {
            if !visited.insert(reference.clone()) {
                continue;
            }

            let depends_on_a_result = match &reference {
                SemanticReference::Type(ty) => {
                    matches!(self.type_data(*ty), TypeData::TypeValuedMemberProjection { .. })
                }
                SemanticReference::ConstantTerm(term) => !matches!(
                    self.constant_term_data(*term),
                    ConstantTermData::Typed { .. }
                        | ConstantTermData::Value(_)
                        | ConstantTermData::IntegerLiteral { .. }
                        | ConstantTermData::Parameter(_)
                ),
                _ => false,
            };

            if depends_on_a_result {
                return false;
            }

            self.written_references(reference, |part| pending.push(part));
        }

        true
    }
}
