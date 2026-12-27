use std::collections::BTreeSet;

use bray_symbols::{ConstantTermData, GenericParameterSymbolId, SemanticReference, SemanticValueStore, TypeData};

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
    /// Returns whether binding the parameter to this type or constant would make the binding contain itself, also
    /// through the bindings of other type parameters.
    pub(super) fn contains_parameter(&self, root: SemanticReference, parameter: GenericParameterSymbolId) -> bool {
        let mut pending = vec![root];
        let mut visited = BTreeSet::new();

        while let Some(reference) = pending.pop() {
            if !visited.insert(reference.clone()) {
                continue;
            }

            match (&reference, parameter) {
                (SemanticReference::Type(ty), GenericParameterSymbolId::Type(parameter))
                    if *self.values.type_data(*ty) == TypeData::TypeParameter(parameter) =>
                {
                    return true;
                }
                (SemanticReference::ConstantTerm(term), GenericParameterSymbolId::Const(parameter))
                    if *self.values.constant_term_data(*term) == ConstantTermData::Parameter(parameter) =>
                {
                    return true;
                }
                // A constant can mention a type parameter without containing a value of that type.
                (SemanticReference::ConstantTerm(_), GenericParameterSymbolId::Type(_)) => {}
                // A member of an open type can be any type, so also one that makes a binding of that type to itself true.
                (SemanticReference::Type(ty), GenericParameterSymbolId::Type(_))
                    if matches!(self.values.type_data(*ty), TypeData::TypeValuedMemberProjection { .. }) => {}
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

#[cfg(test)]
mod tests {
    use super::SemanticUnifier;
    use bray_symbols::{
        ConstantProjection, ConstantProjectionKind, ConstantTermData, GenericConstParameterSymbolId, SemanticReference,
        SemanticValueStore, SymbolId,
    };

    #[test]
    fn occurrence_checks_include_index_and_slice_bounds() {
        let values = SemanticValueStore::try_new().expect("fixture semantic value store must be valid");

        let parameter = GenericConstParameterSymbolId::from_symbol_id(SymbolId::new(1));

        let parameter_term = values
            .intern_constant_term(ConstantTermData::Parameter(parameter))
            .expect("fixture constant term must be interned");

        let subject = values
            .intern_constant_term(ConstantTermData::array([]))
            .expect("fixture constant term must be interned");

        let unifier = SemanticUnifier::new(&[], &[], &values);

        for kind in [
            ConstantProjectionKind::ArrayElement(parameter_term),
            ConstantProjectionKind::ArraySlice { lower: Some(parameter_term), upper: None },
            ConstantProjectionKind::ArraySlice { lower: None, upper: Some(parameter_term) },
        ] {
            let term = values
                .intern_constant_term(ConstantTermData::Projection(ConstantProjection::new(subject, kind)))
                .expect("fixture constant term must be interned");

            assert!(unifier.contains_parameter(SemanticReference::ConstantTerm(term), parameter.into()));

            assert!(!unifier.contains_parameter(
                SemanticReference::ConstantTerm(term),
                GenericConstParameterSymbolId::from_symbol_id(SymbolId::new(2)).into()
            ));
        }
    }
}
