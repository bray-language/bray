//! What the check of `isolated(...)` conditions needs to know about the types of a body.

use std::collections::{BTreeMap, BTreeSet};

use bray_bound_tree::{BoundUnitKey, StorageProjection};
use bray_checker::flow::DeclaredInputs;
use bray_symbols::{SymbolOrdinal, TypeData, TypeId};

use super::super::Compilation;
use super::borrow_types::BodyBorrowTypes;
use super::borrows::TypeContents;
use super::clauses::OwnClauses;
use super::limited::BodyScope;
use crate::fact::{CancellationToken, FactQueryError};

/// What the types of a body say about isolated storage. A body without such conditions asks for none of it.
pub(super) struct IsolationTypes {
    /// Which types can lead to raw memory that can hold a borrow.
    pub(super) raw_borrows: TypeContents,
    /// Which types lead to atomic or guarded storage behind a shared borrow.
    pub(super) shared_open: TypeContents,
    /// The parts of each type that can hold a borrow.
    pub(super) borrowing_parts: BTreeMap<TypeId, Vec<StorageProjection>>,
}

impl IsolationTypes {
    pub(super) fn unused() -> Self {
        Self {
            raw_borrows: TypeContents::raw_borrows(),
            shared_open: TypeContents::shared_open_storage(),
            borrowing_parts: BTreeMap::new(),
        }
    }
}

impl Compilation {
    /// Returns the types of a body's inputs when its declaration has an `isolated(...)` postcondition, whose check also
    /// asks about inputs that the body doesn't use.
    pub(super) fn isolating_inputs(
        &self,
        own: Option<&DeclaredInputs>,
        key: &BoundUnitKey,
        cancellation: &CancellationToken,
    ) -> Result<Vec<TypeId>, FactQueryError> {
        if own.is_none_or(|own| own.isolated.is_empty()) {
            return Ok(Vec::new());
        }

        Ok(self.with_input_types(OwnClauses::default(), key, cancellation)?.inputs)
    }

    /// Returns what the types of a body say about isolated storage, and adds the types that can lead to a raw pointer to
    /// `pointers`.
    pub(super) fn isolation_types(
        &self,
        types: &BodyBorrowTypes,
        pointers: &mut TypeContents,
        key: &BoundUnitKey,
        scope: BodyScope<'_>,
        cancellation: &CancellationToken,
    ) -> Result<IsolationTypes, FactQueryError> {
        let premises = self.stated_type_conditions(key, scope.guards(), cancellation)?.into();
        let mut raw_borrows = TypeContents::raw_borrows();
        let mut shared_open = TypeContents::shared_open_storage().with_premises(&premises);

        for ty in types.any.asked() {
            self.may_contain(ty, &mut raw_borrows)?;
            self.may_contain(ty, &mut shared_open)?;
            self.may_contain(ty, pointers)?;
        }

        Ok(IsolationTypes {
            raw_borrows,
            shared_open,
            borrowing_parts: self.borrowing_parts(types.any.asked(), cancellation)?,
        })
    }

    /// Returns the parts that can hold a borrow, for each tuple and for each struct whose structure is known, among
    /// `types` or behind a reference among them.
    fn borrowing_parts(
        &self,
        types: impl Iterator<Item = TypeId>,
        cancellation: &CancellationToken,
    ) -> Result<BTreeMap<TypeId, Vec<StorageProjection>>, FactQueryError> {
        let values = self.semantic_value_store()?;
        let mut borrows = TypeContents::borrows();
        let mut found = BTreeMap::new();

        for ty in types.map(|ty| values.unborrowed_type(ty)).collect::<BTreeSet<_>>() {
            if let Some(parts) = self.borrowing_parts_of(ty, &mut borrows, cancellation)? {
                found.insert(ty, parts);
            }
        }

        Ok(found)
    }

    /// Returns the parts of a type that can hold a borrow, when it is a tuple or a struct whose structure is known.
    /// `borrows` searches for borrows.
    pub(super) fn borrowing_parts_of(
        &self,
        ty: TypeId,
        borrows: &mut TypeContents,
        cancellation: &CancellationToken,
    ) -> Result<Option<Vec<StorageProjection>>, FactQueryError> {
        let values = self.semantic_value_store()?;
        let mut parts = Vec::new();

        let (definition, substitution) = match values.type_data(ty) {
            TypeData::Named { definition, substitution } => (*definition, *substitution),
            TypeData::Tuple(elements) => {
                for (position, element) in (0..).zip(elements.iter()) {
                    if self.may_contain(*element, borrows)? {
                        parts.push(StorageProjection::TupleElement(SymbolOrdinal::new(position)));
                    }
                }

                return Ok(Some(parts));
            }
            _ => return Ok(None),
        };

        if self
            .available_compiler_known_symbols()
            .type_representation(values, ty)
            .is_some()
            || self.basic_content_of(definition, substitution)?.is_some()
        {
            return Ok(None);
        }

        let Some(fields) = self.type_fields(definition, substitution, cancellation)? else {
            return Ok(None);
        };

        for field in fields.iter() {
            if self.may_contain(field.ty, borrows)? {
                parts.push(field.selector);
            }
        }

        Ok(Some(parts))
    }
}
