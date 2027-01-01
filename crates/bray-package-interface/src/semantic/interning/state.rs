use std::collections::BTreeSet;

use bray_symbols::{
    CallableInstanceId, ConstantTermId, ConstantValueId, GenericSubstitutionId, ImplementationInstanceId,
    ImplementationSymbolId, SemanticValueStore, TraitApplicationId, TypeId,
};

use crate::InterfaceSemantics;
use crate::semantic::model::ValueTable;

use super::{ImportedSemantics, InterfaceSemanticInternError, InterfaceSymbolResolver};

pub(in crate::semantic) struct InternState<'store> {
    pub(super) store: &'store SemanticValueStore,
    pub(super) types: ValueTable<Option<TypeId>>,
    pub(super) constant_values: ValueTable<Option<ConstantValueId>>,
    pub(super) constant_terms: ValueTable<Option<ConstantTermId>>,
    pub(super) substitutions: ValueTable<Option<GenericSubstitutionId>>,
    pub(super) trait_applications: ValueTable<Option<TraitApplicationId>>,
    pub(super) callable_instances: ValueTable<Option<CallableInstanceId>>,
    pub(super) implementation_instances: ValueTable<Option<ImplementationInstanceId>>,
}

impl<'store> InternState<'store> {
    pub(super) fn new(semantics: &InterfaceSemantics, store: &'store SemanticValueStore) -> Self {
        Self {
            store,
            types: semantics.types.with_ids(None),
            constant_values: semantics.constant_values.with_ids(None),
            constant_terms: semantics.constant_terms.with_ids(None),
            substitutions: semantics.substitutions.with_ids(None),
            trait_applications: semantics.trait_applications.with_ids(None),
            callable_instances: semantics.callable_instances.with_ids(None),
            implementation_instances: semantics.implementation_instances.with_ids(None),
        }
    }

    pub(super) fn from_imported(semantics: &ImportedSemantics, store: &'store SemanticValueStore) -> Self {
        Self {
            store,
            types: resolved(&semantics.types),
            constant_values: resolved(&semantics.constant_values),
            constant_terms: resolved(&semantics.constant_terms),
            substitutions: resolved(&semantics.substitutions),
            trait_applications: resolved(&semantics.trait_applications),
            callable_instances: resolved(&semantics.callable_instances),
            implementation_instances: resolved(&semantics.implementation_instances),
        }
    }

    pub(super) fn has_pending(&self) -> bool {
        self.resolved_count() < self.total_count()
    }

    pub(super) fn resolved_count(&self) -> usize {
        self.types.iter().flatten().count()
            + self.constant_values.iter().flatten().count()
            + self.constant_terms.iter().flatten().count()
            + self.substitutions.iter().flatten().count()
            + self.trait_applications.iter().flatten().count()
            + self.callable_instances.iter().flatten().count()
            + self.implementation_instances.iter().flatten().count()
    }

    pub(super) fn total_count(&self) -> usize {
        self.types.len()
            + self.constant_values.len()
            + self.constant_terms.len()
            + self.substitutions.len()
            + self.trait_applications.len()
            + self.callable_instances.len()
            + self.implementation_instances.len()
    }

    pub(super) fn intern_pass(
        &mut self,
        semantics: &InterfaceSemantics,
        store: &SemanticValueStore,
        symbols: &impl InterfaceSymbolResolver,
        participating: &BTreeSet<ImplementationSymbolId>,
    ) -> Result<(), InterfaceSemanticInternError> {
        self.intern_substitutions(semantics, store, symbols, participating)?;
        self.intern_trait_applications(semantics, store, symbols)?;
        self.intern_callable_instances(semantics, store, symbols)?;
        self.intern_implementation_instances(semantics, store, symbols)?;
        self.intern_types(semantics, store, symbols)?;
        self.intern_constant_values(semantics, store, symbols)?;

        self.intern_constant_terms(semantics, store, symbols)
    }
}

fn resolved<I: Copy>(table: &ValueTable<I>) -> ValueTable<Option<I>> {
    table.clone().map(Some)
}
