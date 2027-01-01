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

    /// Returns how many boxes are between a value of type `ty` and the `expected` type, or the innermost value that
    /// its borrows and boxes lead to.
    pub fn boxes_around(&self, mut ty: TypeId, expected: Option<TypeId>) -> usize {
        let mut boxes = 0;

        while Some(ty) != expected {
            ty = match self.type_data(ty) {
                TypeData::Borrow { target, .. } => *target,
                TypeData::OwnedIndirection { target, .. } => {
                    boxes += 1;

                    *target
                }
                _ => break,
            };
        }

        boxes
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

    #[test]
    fn boxes_are_counted_up_to_the_expected_type() {
        let values = store();

        let intern = |data| values.intern_type(data).expect("fixture type must be interned");

        let unit = intern(TypeData::tuple([]));
        let inner = intern(TypeData::OwnedIndirection { storage: unit, target: unit });
        let shared = intern(TypeData::Borrow { kind: crate::BorrowKind::Shared, target: inner });
        let outer = intern(TypeData::OwnedIndirection { storage: unit, target: shared });

        assert_eq!(values.boxes_around(unit, None), 0);
        assert_eq!(values.boxes_around(shared, None), 1);
        assert_eq!(values.boxes_around(outer, None), 2);
        assert_eq!(values.boxes_around(outer, Some(shared)), 1);
        assert_eq!(values.boxes_around(shared, Some(inner)), 0);
    }
}
