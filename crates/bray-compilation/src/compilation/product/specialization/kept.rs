use std::hash::Hash;
use std::sync::Mutex;

use bray_codegen::{CodegenGenericArgument, CodegenInstanceKey};
use bray_ir::MirCallableSelection;
use bray_symbols::{DefaultValueProvider, GenericArgument, ImplementationInstanceId, ImplementationRequirementKey};
use hashbrown::HashMap;

use super::identity::content::StructuralSemanticValue;
use super::selection::ConcreteCodegenCallee;

/// What code generation has selected so far. Reachability, inlining and the mappings ask about the same calls, many calls
/// ask about the same implementations, and many bodies name the same types and declarations.
#[derive(Default)]
pub(in crate::compilation) struct KeptSelections {
    callees: Mutex<HashMap<CallSelection, ConcreteCodegenCallee>>,
    provided: Mutex<HashMap<ImplementationInstanceId, ProvidedRequirement>>,
    identities: Mutex<HashMap<StructuralSemanticValue, [u8; 32]>>,
    arguments: Mutex<HashMap<GenericArgument, CodegenGenericArgument>>,
}

/// A call in the body of a concrete instance, wherever the call stands in it.
#[derive(Eq, Hash, PartialEq)]
pub(super) struct CallSelection {
    pub(super) owner: CodegenInstanceKey,
    pub(super) callable: MirCallableSelection,
    pub(super) default_provider: Option<DefaultValueProvider>,
}

/// The type and the trait application that an implementation provides.
#[derive(Clone, Copy)]
pub(super) struct ProvidedRequirement {
    pub(super) written: ImplementationRequirementKey,
    /// The same with the integers of the target in place of `isize` and `usize`.
    pub(super) realized: ImplementationRequirementKey,
}

impl KeptSelections {
    pub(super) fn callee<E>(
        &self,
        call: CallSelection,
        select: impl FnOnce() -> Result<ConcreteCodegenCallee, E>,
    ) -> Result<ConcreteCodegenCallee, E> {
        kept(&self.callees, call, select)
    }

    pub(super) fn provided<E>(
        &self,
        witness: ImplementationInstanceId,
        find: impl FnOnce() -> Result<ProvidedRequirement, E>,
    ) -> Result<ProvidedRequirement, E> {
        kept(&self.provided, witness, find)
    }

    /// Returns the identity of a value that is the same in every build.
    pub(in crate::compilation::product) fn identity<E>(
        &self,
        value: StructuralSemanticValue,
        find: impl FnOnce() -> Result<[u8; 32], E>,
    ) -> Result<[u8; 32], E> {
        kept(&self.identities, value, find)
    }

    /// Returns what a generic argument contributes to the identity of an instance.
    pub(super) fn argument<E>(
        &self,
        argument: GenericArgument,
        find: impl FnOnce() -> Result<CodegenGenericArgument, E>,
    ) -> Result<CodegenGenericArgument, E> {
        kept(&self.arguments, argument, find)
    }
}

/// Returns the value for a key and finds it when nobody has yet. Two threads can find the same value at the same time.
fn kept<K: Eq + Hash, V: Clone, E>(
    values: &Mutex<HashMap<K, V>>,
    key: K,
    find: impl FnOnce() -> Result<V, E>,
) -> Result<V, E> {
    const POISONED: &str = "no thread panics while it holds the kept selections";

    // The clone ends the lock before anything else runs.
    let known = values.lock().expect(POISONED).get(&key).cloned();

    if let Some(known) = known {
        return Ok(known);
    }

    let found = find()?;

    // Another thread can have found the same value, and the caller takes this one with it.
    values.lock().expect(POISONED).insert(key, found.clone());

    Ok(found)
}
