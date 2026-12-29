use super::SemanticValueStore;
use crate::{BorrowKind, TypeData, TypeId};

impl SemanticValueStore {
    /// Returns the type beneath every borrow layer without granting access authority.
    pub fn unborrowed_type(&self, mut ty: TypeId) -> TypeId {
        loop {
            let data = self.type_data(ty);

            let TypeData::Borrow { target, .. } = data else {
                return ty;
            };

            ty = *target;
        }
    }

    /// Returns the type of the value that is there beneath every borrow and nullable layer, unless it is absent.
    pub fn present_type(&self, ty: TypeId) -> TypeId {
        let mut present = self.unborrowed_type(ty);

        while let TypeData::Nullable(inner) = self.type_data(present) {
            present = self.unborrowed_type(*inner);
        }

        present
    }

    /// Returns whether a type is a box of a trait view, which hides the type of the value that it owns.
    pub fn is_owned_view(&self, ty: TypeId) -> bool {
        matches!(self.type_data(ty), TypeData::OwnedIndirection { target, .. }
            if matches!(self.type_data(*target), TypeData::TraitView(_)))
    }

    /// Follows the borrows and boxes that a receiver holds to the expected type, as implicit projection does. Returns
    /// the weakest kind of borrow on the way when the receiver reaches the type.
    pub fn implicit_projection(&self, receiver: TypeId, expected: TypeId) -> Option<Option<BorrowKind>> {
        let mut actual = receiver;
        let mut borrow = None;

        while actual != expected {
            actual = match self.type_data(actual) {
                TypeData::Borrow { target, kind } => {
                    if borrow != Some(BorrowKind::Shared) {
                        borrow = Some(*kind);
                    }

                    *target
                }
                TypeData::OwnedIndirection { target, .. } => *target,
                _ => return None,
            };
        }

        Some(borrow)
    }
}

#[cfg(test)]
mod tests {
    use crate::{SemanticValueStore, TypeData};

    fn store() -> SemanticValueStore {
        SemanticValueStore::try_new().expect("a store must be created")
    }

    #[test]
    fn layers_come_off_from_the_outside() {
        let values = store();

        let unit = values.intern_type(TypeData::tuple([])).expect("fixture type must be interned");

        let shared = values
            .intern_type(TypeData::Borrow { kind: crate::BorrowKind::Shared, target: unit })
            .expect("fixture type must be interned");

        let mutable = values
            .intern_type(TypeData::Borrow { kind: crate::BorrowKind::Mutable, target: shared })
            .expect("fixture type must be interned");

        let nullable = values
            .intern_type(TypeData::Nullable(shared))
            .expect("fixture type must be interned");

        for ty in [unit, shared, mutable] {
            assert_eq!(values.unborrowed_type(ty), unit);
        }

        assert_eq!(values.unborrowed_type(nullable), nullable);

        for ty in [unit, mutable, nullable] {
            assert_eq!(values.present_type(ty), unit);
        }

        let foreign = store().intern_type(TypeData::tuple([])).expect("fixture type must be interned");

        assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| values.unborrowed_type(foreign))).is_err());
    }
}
