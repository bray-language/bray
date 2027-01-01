//! The properties of the target that what the compiler knows about declarations and bodies depends on.

use std::collections::BTreeSet;

use bray_bound_tree::{BoundUnitKey, BoundUnitKind};
use bray_ir::{MirOperationKind, MirUnit};
use bray_lowering::LoweredUnit;
use bray_symbols::{
    AnySymbolId, CallableDefinitionId, CallableSymbolId, PredicateDefinitionSymbolId, SelfTypeContext, TargetInput,
    TargetInputs,
};
use bray_target::TargetPropertyKind;
use hashbrown::HashMap;

use super::super::Compilation;
use super::callees::declared_callee;
use crate::compilation::binder::{binding_query_error, contract_target_inputs, imported_target_inputs};
use crate::fact::{CancellationToken, FactQueryError};

impl Compilation {
    /// Returns the properties of the target that the checked results of declarations in this package rely on: what the
    /// users of each one know about it, and what the flow checker relied on in each body that it can reach in this
    /// package.
    pub(in crate::compilation) fn exported_targets(
        &self,
        owners: impl IntoIterator<Item = AnySymbolId>,
        cancellation: &CancellationToken,
    ) -> Result<HashMap<AnySymbolId, TargetInputs>, FactQueryError> {
        let mut exported = HashMap::new();
        let mut callables = Vec::new();

        for owner in owners {
            match CallableDefinitionId::try_new(owner) {
                Some(callable) => callables.push(callable),
                None => {
                    let targets = self
                        .visible_targets(owner, cancellation)?
                        .union(&self.condition_targets(owner, cancellation)?);

                    exported.insert(owner, targets);
                }
            }
        }

        let mut bodies = HashMap::new();
        let mut pending = callables.clone();

        while let Some(callable) = pending.pop() {
            if bodies.contains_key(&callable) {
                continue;
            }

            let body = self.callable_targets(callable, cancellation)?;

            pending.extend(&body.1);
            bodies.insert(callable, body);
        }

        let components =
            bray_base::strongly_connected_components(callables, |callable| bodies[&callable].1.iter().copied());

        // A component comes before those that it calls. All members of one reach the same bodies.
        for component in components.into_iter().rev() {
            let targets = component.iter().fold(TargetInputs::EMPTY, |targets, member| {
                let (own, callees) = &bodies[member];

                callees
                    .iter()
                    .filter_map(|callee| exported.get(&callee.callable_symbol().into_any()))
                    .fold(targets.union(own), |targets, called| targets.union(called))
            });

            exported.extend(
                component
                    .into_iter()
                    .map(|member| (member.callable_symbol().into_any(), targets.clone())),
            );
        }

        Ok(exported)
    }

    /// Returns the properties of the target that a callable relies on by itself, and the callables that it calls.
    fn callable_targets(
        &self,
        callable: CallableDefinitionId,
        cancellation: &CancellationToken,
    ) -> Result<(TargetInputs, BTreeSet<CallableDefinitionId>), FactQueryError> {
        let targets = self.visible_targets(callable.callable_symbol().into_any(), cancellation)?;

        let Some(key) = self.callable_body_key(callable)? else {
            return Ok((targets, BTreeSet::new()));
        };

        let lowered = self.lowered_unit_with_cancellation(key, cancellation)?;

        let Some(LoweredUnit::Mir(mir)) = lowered.value() else {
            return Ok((targets, BTreeSet::new()));
        };

        let callees = mir
            .operations()
            .iter()
            .filter_map(|operation| match operation.kind() {
                MirOperationKind::Call(call) => {
                    declared_callee(call).and_then(|callee| CallableDefinitionId::try_new(callee.into_any()))
                }
                _ => None,
            })
            .collect();

        Ok((targets.union(mir.assumed_targets()), callees))
    }

    /// Returns the properties of the target that the condition of a predicate of this package depends on, or what one of
    /// its types or traits requires of its values.
    fn condition_targets(
        &self,
        owner: AnySymbolId,
        cancellation: &CancellationToken,
    ) -> Result<TargetInputs, FactQueryError> {
        let keys = if let Some(predicate) = PredicateDefinitionSymbolId::try_from_any(owner) {
            self.predicate_definition_key(predicate)?.into_iter().collect()
        } else if let Some(SelfTypeContext::NamedType(_) | SelfTypeContext::Trait(_)) = SelfTypeContext::try_new(owner)
        {
            self.type_requirement_keys(owner)?
        } else {
            Vec::new()
        };

        keys.into_iter().try_fold(TargetInputs::EMPTY, |targets, key| {
            Ok(targets.union(&self.unit_target_inputs(key, cancellation)?))
        })
    }

    /// Returns the properties of the target that what callers know about a declaration's body depends on.
    fn visible_targets(
        &self,
        declaration: AnySymbolId,
        cancellation: &CancellationToken,
    ) -> Result<TargetInputs, FactQueryError> {
        let body = self.declared_visible_body(declaration, cancellation)?;

        Ok(body
            .and_then(|body| body.value().as_ref().map(|body| body.targets.clone()))
            .unwrap_or_default())
    }

    /// Returns the properties of the target that what is known inside a body can depend on: those that its own constants
    /// read, those behind its own contract and the contracts and default values of its calls, and the width of a pointer
    /// when its proofs use the size limit.
    pub(super) fn assumed_targets(
        &self,
        mir: &MirUnit,
        key: &BoundUnitKey,
        reads_pointer_width: bool,
        cancellation: &CancellationToken,
    ) -> Result<TargetInputs, FactQueryError> {
        let mut targets = self.unit_target_inputs(key.clone(), cancellation)?;
        let mut called = BTreeSet::new();

        called.extend(self.body_callable(key)?.map(CallableSymbolId::into_any));

        for operation in mir.operations() {
            let MirOperationKind::Call(call) = operation.kind() else {
                continue;
            };

            if let Some((provider, _)) = self.evaluated_default(mir, call, cancellation)? {
                if key.kind() != BoundUnitKind::RuntimeDefault {
                    called.insert(provider);
                }
            } else {
                called.extend(declared_callee(call).map(CallableSymbolId::into_any));
            }
        }

        for declaration in called {
            targets = targets.union(&self.declared_targets(declaration, cancellation)?);
        }

        if reads_pointer_width {
            let width = self
                .available_compiler_known_symbols()
                .provider()
                .target_property_symbol(TargetPropertyKind::PointerBits);

            targets = targets.union(&TargetInputs::new(width.map(TargetInput::Property)));
        }

        Ok(targets)
    }

    /// Returns the properties of the target that the contract of a callable, a default value, or what a type or a trait
    /// requires depends on.
    pub(super) fn declared_targets(
        &self,
        declaration: AnySymbolId,
        cancellation: &CancellationToken,
    ) -> Result<TargetInputs, FactQueryError> {
        let context = self.binding_context(cancellation)?;

        if let Some(address) = context.imported_semantic_address(declaration).map_err(binding_query_error)? {
            return imported_target_inputs(&context, address).map_err(binding_query_error);
        }

        if let Some(callable) = CallableSymbolId::try_from_any(declaration) {
            return contract_target_inputs(&context, callable).map_err(binding_query_error);
        }

        Ok(self
            .visible_targets(declaration, cancellation)?
            .union(&self.condition_targets(declaration, cancellation)?))
    }
}
