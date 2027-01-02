//! What a copy of the body of a loop over parts says about its part.

use std::cell::RefCell;
use std::sync::Arc;

use bray_bound_tree::{ConstructionTarget, ConversionTarget, SelectedConversion, SelectedImplementationWitness};
use bray_symbols::{
    ConstantTermId, GenericSubstitutionId, ImplementationInstanceId, ImplementationRequirementKey, SemanticValue,
    SemanticValueStore, SemanticValueStoreError, SymbolIds, TypeId,
};

use crate::{MirCallableReference, MirOperationKind, MirPatternPredicate, MirTerminatorKind, MirTraitViewEntry};

/// Replaces the type of a part, and what satisfies its constraint, throughout a copy.
pub(crate) struct PartSemantics<'a> {
    values: &'a SemanticValueStore,
    /// Nothing for the code that runs before the first part or after the last one.
    substitution: Option<GenericSubstitutionId>,
    /// The types of the cursor, which every copy shares.
    kept: &'a [TypeId],
    /// The first failure. The mapping of local identities has no other way to report one.
    failure: RefCell<Option<SemanticValueStoreError>>,
}

impl<'a> PartSemantics<'a> {
    pub(super) const fn new(
        values: &'a SemanticValueStore,
        substitution: Option<GenericSubstitutionId>,
        kept: &'a [TypeId],
    ) -> Self {
        Self {
            values,
            substitution,
            kept,
            failure: RefCell::new(None),
        }
    }

    /// Returns the first failure since the last call.
    pub(super) fn finish(&self) -> Result<(), SemanticValueStoreError> {
        self.failure.take().map_or(Ok(()), Err)
    }

    fn replace<T: Clone>(
        &self,
        old: &T,
        substitute: impl FnOnce(&SemanticValueStore, GenericSubstitutionId) -> Result<T, SemanticValueStoreError>,
    ) -> T {
        let Some(substitution) = self.substitution else {
            return old.clone();
        };

        substitute(self.values, substitution).unwrap_or_else(|failure| {
            self.failure.borrow_mut().get_or_insert(failure);

            old.clone()
        })
    }

    pub(crate) fn ty(&self, old: TypeId) -> TypeId {
        if self.kept.contains(&old) {
            return old;
        }

        self.replace(&old, |values, substitution| values.substitute_type(old, substitution))
    }

    pub(crate) fn callable(&self, old: MirCallableReference) -> MirCallableReference {
        MirCallableReference::new(self.value(&old.instance()), old.abi())
    }

    pub(crate) fn value<T: SemanticValue<SymbolIds, Mapped<SymbolIds> = T>>(&self, old: &T) -> T {
        self.replace(old, |values, substitution| values.substitute_value(old, substitution))
    }

    pub(crate) fn requirement(&self, old: ImplementationRequirementKey) -> ImplementationRequirementKey {
        let application = old.trait_application();

        ImplementationRequirementKey::new(
            self.ty(old.subject()),
            self.replace(&application, |values, substitution| {
                values.substitute_trait_application(application, substitution)
            }),
        )
    }

    pub(crate) fn implementation(&self, old: ImplementationInstanceId) -> ImplementationInstanceId {
        self.replace(&old, |values, substitution| {
            values.substitute_implementation_instance(old, substitution)
        })
    }

    pub(crate) fn witness(&self, old: SelectedImplementationWitness) -> SelectedImplementationWitness {
        SelectedImplementationWitness::new(self.requirement(old.requirement()), self.implementation(old.witness()))
    }

    pub(crate) fn constant_term(&self, old: ConstantTermId) -> ConstantTermId {
        self.replace(&old, |values, substitution| values.substitute_constant_term(old, substitution))
    }

    /// Replaces a type that the mapping of local identities leaves as it is.
    pub(crate) fn replace_type(&self, ty: &mut TypeId) {
        *ty = self.ty(*ty);
    }

    fn conversion(&self, old: &SelectedConversion) -> SelectedConversion {
        let target = match old.target() {
            ConversionTarget::Composite(parts) => {
                ConversionTarget::Composite(parts.iter().map(|part| self.conversion(part)).collect())
            }
            ConversionTarget::Trait { member, fulfillment, requirement, witness } => ConversionTarget::Trait {
                member: self.value(member),
                fulfillment: self.value(fulfillment),
                requirement: self.requirement(*requirement),
                witness: self.implementation(*witness),
            },
            ConversionTarget::TraitConstraint { member, requirement } => ConversionTarget::TraitConstraint {
                member: self.value(member),
                requirement: self.requirement(*requirement),
            },
            target @ (ConversionTarget::Identity
            | ConversionTarget::CallableContract
            | ConversionTarget::NullablePresent
            | ConversionTarget::BuiltInScalar
            | ConversionTarget::CVariadicPromotion) => target.clone(),
        };

        SelectedConversion::new(self.ty(old.source_type()), self.ty(old.target_type()), target)
    }

    /// Replaces what the mapping of local identities leaves as it is in an operation.
    pub(super) fn replace_in_operation(&self, operation: &mut MirOperationKind) {
        match operation {
            MirOperationKind::Call(call) => call.replace_semantics(self),
            MirOperationKind::Async(crate::MirAsyncOperation::CreateFrame { call, .. }) => call.replace_semantics(self),
            MirOperationKind::Convert { conversion, .. } => *conversion = self.conversion(conversion),
            MirOperationKind::Memory(memory) => memory.replace_semantics(self),
            MirOperationKind::Text(text) => text.replace_semantics(self),
            MirOperationKind::Construct(construction) => {
                if let ConstructionTarget::TypeForm { callable, requirement, witness } = &mut construction.target {
                    *callable = self.value(callable);
                    *requirement = self.requirement(*requirement);
                    *witness = self.implementation(*witness);
                }
            }
            MirOperationKind::NumericConversion { contract: Some(contract), .. } => contract.replace_semantics(self),
            MirOperationKind::ReleaseBuffer { contract: Some(contract), .. } => contract.replace_semantics(self),
            MirOperationKind::DeclaredCallable(selection) => Arc::make_mut(selection).replace_semantics(self),
            MirOperationKind::AdmitOutgoing { owner, .. } | MirOperationKind::DischargeOutgoing { owner, .. } => {
                if let crate::MirOutgoingOwner::Invocation { selection, .. } = owner {
                    selection.replace_semantics(self);
                }
            }
            MirOperationKind::TraitView { owner, entries, .. } => {
                if let Some(owner) = owner {
                    let owner = Arc::make_mut(owner);

                    self.replace_type(&mut owner.ty);

                    for borrow in &mut owner.borrows {
                        borrow.replace_semantics(self);
                    }
                }

                for entry in Arc::make_mut(entries).iter_mut().flatten() {
                    match entry {
                        MirTraitViewEntry::Callable(callable)
                        | MirTraitViewEntry::Consuming(callable)
                        | MirTraitViewEntry::DefaultValue { callable, .. } => callable.replace_semantics(self),
                    }
                }
            }
            MirOperationKind::Store { .. }
            | MirOperationKind::SuppressReport { .. }
            | MirOperationKind::Borrow { .. }
            | MirOperationKind::SliceLength(_)
            | MirOperationKind::ReportPanic { .. }
            | MirOperationKind::PlacePanic { .. }
            | MirOperationKind::ReleaseBuffer { contract: None, .. }
            | MirOperationKind::ReleaseOwnedStorage { .. }
            | MirOperationKind::Destroy { .. }
            | MirOperationKind::Cleanup { .. }
            | MirOperationKind::TraitViewMethod { .. }
            | MirOperationKind::Unary { .. }
            | MirOperationKind::Binary { .. }
            | MirOperationKind::NumericConversion { contract: None, .. }
            | MirOperationKind::Aggregate(_)
            | MirOperationKind::NullableQuery(_)
            | MirOperationKind::PatternProjection { .. }
            | MirOperationKind::Elements(_)
            | MirOperationKind::PanicReport { .. }
            | MirOperationKind::Async(_)
            | MirOperationKind::Host(_)
            | MirOperationKind::AnonymousCallable(_) => {}
        }
    }

    /// Replaces what the mapping of local identities leaves as it is in a terminator.
    pub(super) fn replace_in_terminator(&self, terminator: &mut MirTerminatorKind) {
        match terminator {
            MirTerminatorKind::PatternBranch { predicate: MirPatternPredicate::Constant(term), .. } => {
                *term = self.constant_term(*term);
            }
            MirTerminatorKind::InlineAssembly(assembly) => assembly.replace_semantics(self),
            _ => {}
        }
    }
}
