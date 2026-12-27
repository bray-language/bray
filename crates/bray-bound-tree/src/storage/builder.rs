use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use hashbrown::HashSet;

use super::plan::ValueConsumption;
use crate::{
    BorrowCapabilityId, BoundUnitId, BoundUnitKind, PlannedBorrowCapability, StorageAccess, StorageAccessId,
    StorageAccessPlan, StorageAccessPurpose, StorageAlternative, StorageAlternativeId, StorageBinding,
    StorageBindingTarget, StorageIdentity, StorageIdentityId, StoragePlan,
};
use bray_symbols::{BorrowKind, StaticReferenceSelection, TypeId};

/// Builds the storage plan of one bound unit. A record that belongs to another unit, or that names a record which was not
/// added before, is a bug of the caller.
pub struct StoragePlanBuilder {
    pub(super) unit: BoundUnitId,
    pub(super) kind: BoundUnitKind,
    pub(super) identities: Vec<StorageIdentity>,
    pub(super) static_slots: BTreeMap<Arc<StaticReferenceSelection>, StorageIdentityId>,
    pub(super) temporaries: BTreeMap<crate::BoundExpressionId, StorageIdentityId>,
    /// The value slot of each expression, by the position of the expression.
    pub(super) value_slots: Vec<Option<StorageIdentityId>>,
    pub(super) value_consumptions: BTreeSet<ValueConsumption>,
    /// The type of each identity, by the position of the identity.
    pub(super) identity_types: Vec<Option<TypeId>>,
    pub(super) owned_borrows: BTreeMap<(TypeId, BorrowKind), crate::StorageProtocolCall>,
    pub(super) raw_places: BTreeMap<(TypeId, crate::RawPlaceAccess), (bray_symbols::CallableInstanceData, TypeId)>,
    pub(super) accesses: Vec<StorageAccess>,
    pub(super) alternatives: Vec<StorageAlternative>,
    pub(super) borrow_capabilities: Vec<PlannedBorrowCapability>,
    pub(super) bindings: BTreeMap<StorageBindingTarget, StorageBinding>,
    pub(super) plans: Vec<StorageAccessPlan>,
    pub(super) planned_accesses: HashSet<(
        crate::BoundExecutionSite,
        crate::BoundExpressionId,
        StorageAccessPurpose,
        StorageAccessId,
    )>,
}

impl StoragePlanBuilder {
    /// Starts a storage plan for one exact bound unit.
    pub fn new(unit: BoundUnitId, kind: BoundUnitKind) -> Self {
        Self {
            unit,
            kind,
            identities: Vec::new(),
            static_slots: BTreeMap::new(),
            temporaries: BTreeMap::new(),
            value_slots: Vec::new(),
            value_consumptions: BTreeSet::new(),
            identity_types: Vec::new(),
            owned_borrows: BTreeMap::new(),
            raw_places: BTreeMap::new(),
            accesses: Vec::new(),
            alternatives: Vec::new(),
            borrow_capabilities: Vec::new(),
            bindings: BTreeMap::new(),
            plans: Vec::new(),
            planned_accesses: HashSet::new(),
        }
    }

    /// Adds one persistent storage origin with the checked type that it stores, when that is known. A static has the same
    /// origin at each use.
    pub fn push_identity(&mut self, identity: StorageIdentity, ty: Option<TypeId>) -> StorageIdentityId {
        assert!(
            identity.is_valid_for(self.unit),
            "a storage identity belongs to the unit of its plan: {identity:?}"
        );

        if let StorageIdentity::Static(selection) = &identity
            && let Some(id) = self.static_slots.get(selection)
        {
            return *id;
        }

        let id = StorageIdentityId::from_storage_slot(self.unit, next_slot(self.identities.len()));

        match &identity {
            StorageIdentity::Static(selection) => {
                self.static_slots.insert(Arc::clone(selection), id);
            }
            StorageIdentity::Temporary(expression) => {
                self.temporaries.entry(*expression).or_insert(id);
            }
            _ => {}
        }

        self.identities.push(identity);
        self.identity_types.push(ty);

        id
    }

    /// Registers the actual value slot produced by one runtime expression.
    pub fn set_value_slot(&mut self, expression: crate::BoundExpressionId, identity: StorageIdentityId) {
        let source = self.established_identity(identity);

        assert!(
            matches!(source,
                StorageIdentity::Evaluated(owner) | StorageIdentity::Temporary(owner)
                    | StorageIdentity::Result(crate::AnyBoundNodeId::Expression(owner)) if *owner == expression),
            "the value slot of {expression:?} holds its own value, not {source:?}"
        );

        let index = expression.to_index().expect("an expression has a position in its unit");

        if self.value_slots.len() <= index {
            self.value_slots.resize(index + 1, None);
        }

        let previous = self.value_slots[index].replace(identity);

        assert!(
            previous.is_none_or(|previous| previous == identity),
            "{expression:?} has one value slot, not {previous:?} and {identity:?}"
        );
    }

    /// Returns the already planned materialized value slot.
    pub fn value_slot(&self, expression: crate::BoundExpressionId) -> Option<StorageIdentityId> {
        value_slot(self.unit, &self.value_slots, expression)
    }

    /// Records the evaluated handle consumed after its destination is captured.
    /// This never introduces another physical move or borrow of its source.
    pub fn consume_value(
        &mut self,
        occurrence: crate::BoundExecutionSite,
        phase: crate::StorageValueConsumptionPhase,
        path: crate::StoragePath,
    ) {
        self.assert_occurrence(occurrence);

        assert!(
            path.is_valid_for(self.unit),
            "a consumed path belongs to the unit of its plan: {path:?}"
        );

        let identity = self.established_identity(path.root);

        let produced = match identity {
            StorageIdentity::Evaluated(expression)
            | StorageIdentity::Temporary(expression)
            | StorageIdentity::Result(crate::AnyBoundNodeId::Expression(expression)) => {
                self.value_slot(*expression) == Some(path.root)
            }
            StorageIdentity::InvocationInput { .. }
            | StorageIdentity::InvocationResult(_)
            | StorageIdentity::ScopedCapability { .. } => true,
            _ => false,
        };

        assert!(produced, "a consumed value has its own slot: {identity:?}");

        self.value_consumptions.insert(((occurrence, phase), path));
    }

    /// Records the selected policy borrow of a type.
    pub fn set_owned_borrow(&mut self, owner: TypeId, kind: BorrowKind, call: crate::StorageProtocolCall) {
        let previous = self.owned_borrows.insert((owner, kind), call);

        assert!(
            previous.is_none_or(|previous| previous == call),
            "a type has one policy borrow of each kind, owner: {owner:?}, kind: {kind:?}"
        );
    }

    /// Records the built-in declaration, and its callable type, whose contract an access of a raw place of `pointee` meets.
    pub fn set_raw_place(
        &mut self,
        pointee: TypeId,
        access: crate::RawPlaceAccess,
        contract: (bray_symbols::CallableInstanceData, TypeId),
    ) {
        let previous = self.raw_places.insert((pointee, access), contract);

        assert!(
            previous.is_none_or(|previous| previous == contract),
            "a raw place access has one contract per pointee, pointee: {pointee:?}, access: {access:?}"
        );
    }

    /// Adds one planned borrow or reborrow capability.
    pub fn push_borrow_capability(&mut self, capability: PlannedBorrowCapability) -> BorrowCapabilityId {
        if let Some(occurrence) = capability.occurrence() {
            self.assert_occurrence(occurrence);
        }

        self.assert_access(capability.access());

        if let Some(parent) = capability.parent() {
            self.assert_borrow_capability(parent);
        }

        let id = BorrowCapabilityId::from_storage_slot(self.unit, next_slot(self.borrow_capabilities.len()));

        self.borrow_capabilities.push(capability);

        id
    }

    /// Adds one evaluated storage-access occurrence.
    pub fn push_access(&mut self, access: StorageAccess) -> StorageAccessId {
        assert!(
            access.is_valid_for(self.unit),
            "a storage access belongs to the unit of its plan: {access:?}"
        );

        match access.root() {
            crate::StorageAccessRoot::Storage(storage)
            | crate::StorageAccessRoot::Recovery(storage)
            | crate::StorageAccessRoot::OwnedIndirection { storage, .. } => {
                self.established_identity(storage);
            }
            crate::StorageAccessRoot::Borrow(capability) => self.assert_borrow_capability(capability),
            crate::StorageAccessRoot::BorrowedStorage { capability, storage } => {
                self.assert_borrow_capability(capability);
                self.established_identity(storage);
            }
        }

        let id = StorageAccessId::from_storage_slot(self.unit, next_slot(self.accesses.len()));

        self.accesses.push(access);

        id
    }

    /// Adds one branch-dependent alias after all source accesses are established.
    pub fn push_alternative(
        &mut self,
        pattern: crate::BoundPatternId,
        accesses: impl IntoIterator<Item = StorageAccessId>,
    ) -> StorageAlternativeId {
        assert_eq!(
            pattern.unit(),
            self.unit,
            "an alternative pattern belongs to the unit of its plan"
        );

        let accesses = accesses.into_iter().collect::<Vec<_>>();

        assert!(!accesses.is_empty(), "an alternative has a source access: {pattern:?}");

        for access in &accesses {
            self.assert_access(*access);
        }

        let id = StorageAlternativeId::from_storage_slot(self.unit, next_slot(self.alternatives.len()));

        self.alternatives.push(StorageAlternative::new(pattern, accesses));

        id
    }

    /// Associates a semantic identity with persistent storage or a projected access.
    pub fn bind(&mut self, target: StorageBindingTarget, binding: StorageBinding) {
        if let StorageBindingTarget::PatternSubject(pattern) = target {
            assert_eq!(pattern.unit(), self.unit, "a pattern subject belongs to the unit of its plan");
        }

        match binding {
            StorageBinding::Identity(storage) => {
                self.established_identity(storage);
            }
            StorageBinding::Access(access) => self.assert_access(access),
        }

        assert!(
            self.binding_matches_identity(target, binding),
            "{target:?} binds storage of its own kind, not {binding:?}"
        );

        let previous = self.bindings.insert(target, binding);

        assert!(
            previous.is_none_or(|previous| previous == binding),
            "{target:?} has one binding, not {previous:?} and {binding:?}"
        );
    }

    /// Records an access at its execution node, retaining its source expression.
    pub fn plan_access(
        &mut self,
        node: crate::AnyBoundNodeId,
        expression: crate::BoundExpressionId,
        purpose: StorageAccessPurpose,
        access: StorageAccessId,
    ) {
        self.plan_occurrence_access(node.into(), expression, purpose, access);
    }

    /// Records an access at its exact source or implicit protocol invocation occurrence.
    pub fn plan_occurrence_access(
        &mut self,
        occurrence: crate::BoundExecutionSite,
        expression: crate::BoundExpressionId,
        purpose: StorageAccessPurpose,
        access: StorageAccessId,
    ) {
        self.assert_occurrence(occurrence);
        self.assert_access(access);

        assert_eq!(
            expression.unit(),
            self.unit,
            "a planned expression belongs to the unit of its plan"
        );

        if self.planned_accesses.insert((occurrence, expression, purpose, access)) {
            self.plans.push(StorageAccessPlan::new(occurrence, expression, purpose, access));
        }
    }

    /// Returns the storage or access already associated with a semantic identity.
    pub fn binding(&self, target: StorageBindingTarget) -> Option<StorageBinding> {
        self.bindings.get(&target).copied()
    }

    /// Returns a previously established access.
    pub fn access(&self, id: StorageAccessId) -> Option<&StorageAccess> {
        checked_entry(self.unit, id.unit(), id.storage_index(), &self.accesses)
    }

    /// Returns a previously established storage identity.
    pub fn identity(&self, id: StorageIdentityId) -> Option<&StorageIdentity> {
        checked_entry(self.unit, id.unit(), id.storage_index(), &self.identities)
    }

    /// Returns a previously established borrow capability.
    pub fn borrow_capability(&self, id: BorrowCapabilityId) -> Option<&PlannedBorrowCapability> {
        checked_entry(self.unit, id.unit(), id.storage_index(), &self.borrow_capabilities)
    }

    /// Completes the immutable storage plan.
    pub fn finish(self) -> StoragePlan {
        StoragePlan::new(self)
    }

    fn established_identity(&self, id: StorageIdentityId) -> &StorageIdentity {
        self.identity(id)
            .unwrap_or_else(|| panic!("a storage identity is added before its use: {id:?}"))
    }

    fn assert_access(&self, id: StorageAccessId) {
        assert!(self.access(id).is_some(), "a storage access is added before its use: {id:?}");
    }

    fn assert_borrow_capability(&self, id: BorrowCapabilityId) {
        assert!(
            self.borrow_capability(id).is_some(),
            "a borrow capability is added before its use: {id:?}"
        );
    }

    fn assert_occurrence(&self, occurrence: crate::BoundExecutionSite) {
        assert_eq!(
            occurrence.node().unit(),
            self.unit,
            "an occurrence belongs to the unit of its plan: {occurrence:?}"
        );
    }

    fn binding_matches_identity(&self, target: StorageBindingTarget, binding: StorageBinding) -> bool {
        let StorageBinding::Identity(storage) = binding else {
            return matches!(
                target,
                StorageBindingTarget::Parameter(_)
                    | StorageBindingTarget::Receiver(_)
                    | StorageBindingTarget::AnonymousParameter(_)
                    | StorageBindingTarget::PredicateParameter(_)
                    | StorageBindingTarget::Entry(_)
                    | StorageBindingTarget::Local(_)
                    | StorageBindingTarget::PatternDiscard(_)
                    | StorageBindingTarget::PatternSubject(_)
                    | StorageBindingTarget::ScopedResultPayload(_)
            );
        };

        match (target, self.identity(storage).cloned()) {
            (StorageBindingTarget::InvocationResult(expected), Some(StorageIdentity::InvocationResult(actual))) => {
                expected == actual
            }
            (
                StorageBindingTarget::InvocationResult(crate::BoundExecutionSite::Node(
                    crate::AnyBoundNodeId::Expression(expected),
                )),
                Some(StorageIdentity::CustomIndexBorrow(actual)),
            ) => expected == actual,
            (
                StorageBindingTarget::InvocationResult(crate::BoundExecutionSite::ScopedEnter(expected)),
                Some(StorageIdentity::ScopedCapability { expression, .. }),
            ) => expected == expression,
            (
                StorageBindingTarget::ScopedResultReplacement(expected),
                Some(StorageIdentity::ScopedResultReplacement(actual)),
            ) => expected == actual,
            (
                StorageBindingTarget::InvocationInput { expression, ordinal },
                Some(StorageIdentity::InvocationInput { expression: actual, ordinal: actual_ordinal }),
            ) => expression == actual && ordinal == actual_ordinal,
            (StorageBindingTarget::Parameter(expected), Some(StorageIdentity::Parameter(actual))) => expected == actual,
            (StorageBindingTarget::Receiver(expected), Some(StorageIdentity::Receiver(actual))) => expected == actual,
            (StorageBindingTarget::AnonymousParameter(expected), Some(StorageIdentity::AnonymousParameter(actual))) => {
                expected == actual
            }
            (StorageBindingTarget::PredicateParameter(expected), Some(StorageIdentity::PredicateParameter(actual))) => {
                expected == actual
            }
            (StorageBindingTarget::PatternDiscard(expected), Some(StorageIdentity::LocalOwned(actual))) => {
                actual == expected.into()
            }
            (StorageBindingTarget::Local(expected), Some(StorageIdentity::ContractParameter(actual))) => {
                expected == actual
            }
            (
                StorageBindingTarget::Local(_),
                Some(StorageIdentity::LocalOwned(_) | StorageIdentity::Alternative { .. } | StorageIdentity::Error(_)),
            )
            | (StorageBindingTarget::Result, Some(StorageIdentity::Result(_))) => true,
            (
                StorageBindingTarget::PostconditionResult(expected),
                Some(StorageIdentity::PostconditionResult(actual)),
            ) => expected == actual,
            (StorageBindingTarget::Entry(expected), Some(StorageIdentity::Entry(actual))) => expected == actual,
            _ => false,
        }
    }
}

fn checked_entry<T>(
    expected_unit: BoundUnitId,
    actual_unit: BoundUnitId,
    index: Option<usize>,
    entries: &[T],
) -> Option<&T> {
    if actual_unit != expected_unit {
        return None;
    }

    index.and_then(|index| entries.get(index))
}

/// Returns the value slot of an expression in a table by the position of the expression.
pub(super) fn value_slot(
    unit: BoundUnitId,
    slots: &[Option<StorageIdentityId>],
    expression: crate::BoundExpressionId,
) -> Option<StorageIdentityId> {
    *checked_entry(unit, expression.unit(), expression.to_index(), slots)?
}

fn next_slot(length: usize) -> u32 {
    u32::try_from(length).expect("a unit has fewer storage records than a slot can number")
}

#[cfg(test)]
mod tests {
    use bray_symbols::{CallableParameterSymbolId, SymbolId};

    use super::StoragePlanBuilder;
    use crate::{BoundUnitId, BoundUnitKind, StorageBinding, StorageBindingTarget, StorageIdentity};

    #[test]
    fn owned_borrow_selections_are_stable_and_distinguish_borrow_kinds() {
        use crate::StorageProtocolCall;

        use bray_symbols::{
            BorrowKind, CallableDefinitionId, CallableInstanceData, FunctionSymbolId, GenericOwnerId,
            GenericSubstitutionData, SemanticValueStore, TypeData,
        };

        let values = SemanticValueStore::try_new().expect("fixture semantic value store must be valid");

        let ty = values.intern_type(TypeData::tuple([])).expect("fixture type must be interned");

        let other = values
            .intern_type(TypeData::Nullable(ty))
            .expect("fixture type must be interned");

        let function = FunctionSymbolId::from_symbol_id(SymbolId::new(1));

        let substitution = values
            .intern_generic_substitution(
                GenericSubstitutionData::try_new(
                    GenericOwnerId::try_new(function.into()).expect("fixture generic owner id must be valid"),
                    [],
                    [],
                )
                .expect("fixture generic substitution data must be valid"),
            )
            .expect("fixture generic substitution must be interned");

        let callable = CallableInstanceData::new(
            CallableDefinitionId::try_new(function.into()).expect("fixture callable definition id must be valid"),
            substitution,
        );

        let shared = StorageProtocolCall::new(callable, ty, ty, ty);
        let mutable = StorageProtocolCall::new(callable, ty, ty, other);
        let mut builder = StoragePlanBuilder::new(BoundUnitId::new(4), BoundUnitKind::CallableBody);

        builder.set_owned_borrow(ty, BorrowKind::Shared, shared);
        builder.set_owned_borrow(ty, BorrowKind::Shared, shared);
        builder.set_owned_borrow(ty, BorrowKind::Mutable, mutable);

        let plan = builder.finish();

        assert_eq!(plan.owned_borrow(ty, BorrowKind::Shared), Some(shared));
        assert_eq!(plan.owned_borrow(ty, BorrowKind::Mutable), Some(mutable));
        assert_eq!(plan.owned_borrow(other, BorrowKind::Shared), None);
        assert_eq!(plan.owned_borrows().count(), 2);
    }

    #[test]
    #[should_panic(expected = "binds storage of its own kind")]
    fn builders_reject_incompatible_identity_relationships() {
        let unit = BoundUnitId::new(4);
        let parameter = CallableParameterSymbolId::from_symbol_id(SymbolId::new(2));
        let mut builder = StoragePlanBuilder::new(unit, BoundUnitKind::CallableBody);

        let storage = builder.push_identity(StorageIdentity::Parameter(parameter), None);

        builder.bind(StorageBindingTarget::Result, StorageBinding::Identity(storage));
    }
}
