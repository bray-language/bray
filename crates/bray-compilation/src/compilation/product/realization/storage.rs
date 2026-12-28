use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use bray_codegen::{CodegenInstanceKey, CodegenStaticInstanceKey, CodegenTarget, demanded_runtime_references_for_mir};
use bray_runtime_interface::{BinarySymbolName, RuntimeArtifact, RuntimeArtifactPlan};
use bray_symbols::{StaticReferenceSelection, TypeId};

use super::super::super::{CodegenPreparationError, Compilation};
use super::super::specialization::{ConcreteCodegenInstance, ConcreteCodegenReachability};
use super::statics::ConcreteStaticRealization;
use crate::fact::CancellationToken;

/// The statics that reachable code uses, by their identity.
pub(in crate::compilation::product) type ReachableStatics =
    BTreeMap<CodegenStaticInstanceKey, ConcreteStaticRealization>;

/// The statics that each function and all code it reaches can access.
type StaticAccesses<'a> = BTreeMap<&'a CodegenInstanceKey, Arc<BTreeSet<CodegenStaticInstanceKey>>>;

/// Returns the identities of statics in selected native code.
fn native_accesses<'a>(
    identities: &'a [[u8; 32]],
    statics: &'a BTreeMap<[u8; 32], &bray_native_artifact::NativeStatic>,
    target: &'a bray_ir::MirTargetContract,
) -> impl Iterator<Item = CodegenStaticInstanceKey> + 'a {
    identities.iter().map(move |identity| {
        let entry = statics
            .get(identity)
            .expect("resolved native accesses must retain their static metadata");

        CodegenStaticInstanceKey::new(Arc::from(entry.order_key()), target, entry.duration())
    })
}

impl Compilation {
    pub(in crate::compilation::product) fn codegen_static_definition(
        &self,
        owner: &ConcreteCodegenInstance,
        target: &CodegenTarget,
        cancellation: &CancellationToken,
    ) -> Result<Option<(BinarySymbolName, bray_symbols::NativeSymbolBinding)>, CodegenPreparationError> {
        let Some(instance) = owner.static_instance() else {
            return Ok(None);
        };

        let reference = StaticReferenceSelection::closed(instance.clone());

        let (_, symbol) = self.codegen_static_identity(owner, &reference, instance, target, cancellation)?;

        let binding = self
            .optional_native_static_contract(&reference, cancellation)?
            .map_or(bray_symbols::NativeSymbolBinding::Strong, |native| native.symbol.binding());

        Ok(Some((symbol, binding)))
    }

    /// Returns the statics that reachable code uses.
    pub(in crate::compilation::product) fn reachable_statics(
        &self,
        reachability: &ConcreteCodegenReachability,
        target: &CodegenTarget,
        cancellation: &CancellationToken,
    ) -> Result<ReachableStatics, CodegenPreparationError> {
        let mut statics = BTreeMap::new();

        for instance in reachability.graph().instances() {
            let owner = reachability
                .instance(instance.key())
                .expect("reachable static consumer must have a concrete realization");

            for reference in self.codegen_static_references_for_mir(owner, instance.mir(), cancellation) {
                let realization = self.concrete_codegen_static(owner, &*reference?, target, cancellation)?;

                // The table owns its Arc-backed keys independently of the realizations.
                statics.entry(realization.key.clone()).or_insert(realization);
            }
        }

        Ok(statics)
    }

    /// Returns the statics that the start and the end of each of `statics` can access.
    pub(in crate::compilation::product) fn lifecycle_accesses<'a>(
        &self,
        statics: &'a ReachableStatics,
        reachability: &'a ConcreteCodegenReachability,
        native: &bray_native_artifact::NativeUnitSelection,
        runtime: Option<&RuntimeArtifact>,
        cancellation: &CancellationToken,
    ) -> Result<StaticAccesses<'a>, CodegenPreparationError> {
        let native_statics = native
            .statics()
            .iter()
            .map(|entry| (entry.identity(), entry))
            .collect::<BTreeMap<_, _>>();

        reachability.with_reachable_code(
            statics
                .values()
                .flat_map(ConcreteStaticRealization::lifecycle_functions)
                .map(ConcreteCodegenInstance::key),
            |key| self.direct_static_accesses(key, reachability, native, &native_statics, runtime, cancellation),
            |accesses, others| accesses.extend(others.iter().cloned()),
        )
    }

    /// Returns the statics that one function accesses itself.
    fn direct_static_accesses(
        &self,
        key: &CodegenInstanceKey,
        reachability: &ConcreteCodegenReachability,
        native: &bray_native_artifact::NativeUnitSelection,
        native_statics: &BTreeMap<[u8; 32], &bray_native_artifact::NativeStatic>,
        runtime: Option<&RuntimeArtifact>,
        cancellation: &CancellationToken,
    ) -> Result<BTreeSet<CodegenStaticInstanceKey>, CodegenPreparationError> {
        cancellation.check()?;

        let target = bray_target::NativeTarget::for_identity(key.target().identity())
            .expect("a native callable must have a native target");

        let symbol = |name: &BinarySymbolName| {
            bray_symbols::NativeSymbolContract::required_name(
                bray_base::NonEmptySharedStr::try_new(target.object_symbol_name(name.as_str()).as_ref())
                    .expect("a native callable must have a nonempty symbol"),
            )
        };

        if let Some(selected) = reachability.selected_native(key) {
            let identities = native
                .static_accesses(&symbol(&selected.symbol))
                .expect("selected native callable must be a resolved native demand");

            return Ok(native_accesses(identities, native_statics, key.target()).collect());
        }

        let Some(instance) = reachability.graph().instance(key) else {
            assert!(
                reachability.graph().is_external(key),
                "reachable callable must have MIR or an external binding"
            );

            return Ok(BTreeSet::new());
        };

        let owner = reachability
            .instance(key)
            .expect("reachable MIR must have its concrete realization");

        let mut accesses = BTreeSet::new();

        if let Some(runtime) = runtime {
            for reference in demanded_runtime_references_for_mir(instance.mir()) {
                let Some(binding) = runtime.contract().role_binding(reference.role()) else {
                    continue;
                };

                // Newly mapped roles enter the host demand graph on the next closure pass.
                let Some(identities) = native.static_accesses(&symbol(binding.symbol_name())) else {
                    continue;
                };

                accesses.extend(native_accesses(identities, native_statics, key.target()));
            }
        }

        for reference in self.codegen_static_references_for_mir(owner, instance.mir(), cancellation) {
            let (instance, _, _) = self.concrete_codegen_static_selection(owner, &*reference?, cancellation)?;

            let template = self.static_instance_template(instance.template().declaration())?;

            accesses.insert(CodegenStaticInstanceKey::new(
                self.static_cleanup_order_key(&instance, cancellation)?,
                key.target(),
                template.value().duration(),
            ));
        }

        Ok(accesses)
    }

    /// Returns the entries of the product host for `statics`, whose start and end have `lifecycle_accesses`.
    pub(in crate::compilation::product) fn product_static_host_entries(
        &self,
        product_kind: bray_symbols::ProductKind,
        statics: &ReachableStatics,
        lifecycle_accesses: &StaticAccesses<'_>,
        runtime: Option<&RuntimeArtifactPlan>,
        cancellation: &CancellationToken,
    ) -> Result<Vec<ProductStaticHostEntry>, CodegenPreparationError> {
        let runtime_providers = runtime
            .into_iter()
            .flat_map(|runtime| runtime.native_index().units())
            .flat_map(bray_native_artifact::NativeUnit::statics)
            .map(bray_native_artifact::NativeStatic::order_key)
            .collect::<BTreeSet<_>>();

        let mut entries = statics
            .iter()
            .map(|(consumer_key, consumer)| {
                let mut accesses = consumer
                    .lifecycle_functions()
                    .flat_map(|function| lifecycle_accesses[function.key()].iter().cloned())
                    .collect::<BTreeSet<_>>();

                let declarations = consumer
                    .lifecycle_dependencies
                    .iter()
                    .map(|declaration| self.static_declaration_order_prefix(*declaration, cancellation))
                    .collect::<Result<Vec<_>, _>>()?;

                // Runtime bindings close in the final product, whereas reusable static records
                // retain their source-declared lifecycle dependencies.
                let runtime_dependencies = accesses
                    .iter()
                    .filter(|provider| *provider != consumer_key && runtime_providers.contains(provider.order_key()))
                    .cloned()
                    .collect();

                accesses.retain(|provider| declarations.iter().any(|prefix| provider.order_key().starts_with(prefix)));

                Ok((
                    consumer_key.clone(),
                    ProductStaticHostEntry {
                        key: consumer_key.clone(),
                        reference: consumer.reference.clone(),
                        ty: consumer.ty,
                        dependencies: accesses.into_iter().collect(),
                        runtime_dependencies,
                        has_cleanup: consumer.has_cleanup(),
                        has_cleanup_storage: !consumer.outgoing_calls.is_empty(),
                    },
                ))
            })
            .collect::<Result<BTreeMap<_, _>, CodegenPreparationError>>()?;

        let retained = bray_base::transitive_dependencies(
            entries
                .iter()
                .filter(|(_, instance)| product_kind == bray_symbols::ProductKind::Library || instance.requires_host())
                .map(|(key, _)| key.clone()),
            |key| {
                entries[key]
                    .dependencies
                    .iter()
                    .chain(entries[key].runtime_dependencies.iter())
                    .filter(|provider| statics.contains_key(*provider))
                    .cloned()
            },
        );

        entries.retain(|key, _| retained.contains(key));

        let local_dependencies = entries
            .iter()
            .map(|(key, entry)| {
                (
                    key.clone(),
                    entry
                        .dependencies
                        .iter()
                        .filter(|provider| retained.contains(*provider))
                        .cloned()
                        .collect(),
                )
            })
            .collect();

        let keys = entries.keys().map(|key| (key.clone(), key.order_key())).collect();

        let ordered = super::super::structural_order::dependency_order(&local_dependencies, &keys)
            .expect("semantically checked static lifecycle dependencies must be acyclic");

        let entries = ordered
            .into_iter()
            .map(|key| entries.remove(&key).expect("ordered source static must have its host entry"))
            .collect();

        Ok(entries)
    }
}

#[derive(Eq, PartialEq)]
pub(in crate::compilation::product) struct ProductStaticHostEntry {
    key: CodegenStaticInstanceKey,
    reference: StaticReferenceSelection,
    ty: TypeId,
    dependencies: Vec<CodegenStaticInstanceKey>,
    runtime_dependencies: Vec<CodegenStaticInstanceKey>,
    has_cleanup: bool,
    has_cleanup_storage: bool,
}

impl ProductStaticHostEntry {
    pub(in crate::compilation::product) const fn key(&self) -> &CodegenStaticInstanceKey {
        &self.key
    }

    pub(in crate::compilation::product) fn order_key(&self) -> &[u8] {
        self.key.order_key()
    }

    pub(in crate::compilation::product) fn dependencies(&self) -> &[CodegenStaticInstanceKey] {
        &self.dependencies
    }

    pub(in crate::compilation::product) fn runtime_dependencies(&self) -> &[CodegenStaticInstanceKey] {
        &self.runtime_dependencies
    }

    /// Exact-thread storage always needs the host's attachment identity, even without cleanup.
    pub(in crate::compilation::product) fn requires_host(&self) -> bool {
        self.has_cleanup || self.key.duration() == bray_symbols::StaticStorageDuration::ExactThread
    }

    /// Returns whether ending this static runs cleanup. Static cleanup is always synchronous.
    pub(in crate::compilation::product) const fn has_cleanup(&self) -> bool {
        self.has_cleanup
    }

    pub(in crate::compilation::product) const fn has_cleanup_storage(&self) -> bool {
        self.has_cleanup_storage
    }

    pub(in crate::compilation::product) fn lowering_entry(&self) -> bray_lowering::ExecutableHostStatic {
        // Lowered host MIR owns the Arc-backed static reference after planning returns.
        bray_lowering::ExecutableHostStatic::new(self.reference.clone(), self.ty)
    }
}
