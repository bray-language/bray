use std::hash::Hash;
use std::sync::Mutex;

use bray_codegen::{CodegenGenericArgument, CodegenInstanceKey, CodegenSpecialization};
use bray_ir::MirCallableSelection;
use bray_symbols::{DefaultValueProvider, GenericArgument, GenericSubstitutionId, ImplementationInstanceId};
use hashbrown::HashMap;

use super::identity::content::StructuralSemanticValue;
use super::selection::ConcreteCodegenCallee;
use crate::compilation::Compilation;
use crate::fact::FactQueryError;

/// What code generation has selected so far. Reachability, inlining and the mappings ask about the same calls, many calls
/// ask about the same implementations, and many bodies name the same types and declarations.
#[derive(Default)]
pub(in crate::compilation) struct KeptSelections {
    callees: Mutex<HashMap<CallSelection, ConcreteCodegenCallee>>,
    trait_selfs: Mutex<HashMap<ImplementationInstanceId, GenericSubstitutionId>>,
    identities: Mutex<HashMap<StructuralSemanticValue, [u8; 32]>>,
    arguments: Mutex<HashMap<GenericArgument, CodegenGenericArgument>>,
    specializations: Mutex<HashMap<GenericSubstitutionId, CodegenSpecialization>>,
}

/// A call in the body of a concrete instance, wherever the call stands in it.
#[derive(Eq, Hash, PartialEq)]
pub(super) struct CallSelection {
    pub(super) owner: CodegenInstanceKey,
    pub(super) callable: MirCallableSelection,
    pub(super) default_provider: Option<DefaultValueProvider>,
}

impl Compilation {
    /// Returns what code generation has selected so far. The caller depends on every declaration, because what another
    /// evaluation has selected comes from declarations that the caller has not read.
    pub(in crate::compilation) fn codegen_selections(&self) -> Result<&KeptSelections, FactQueryError> {
        self.depend_on_all_symbols()?;

        Ok(&self.state.codegen_selections)
    }
}

impl KeptSelections {
    pub(super) fn callee<E>(
        &self,
        call: CallSelection,
        select: impl FnOnce() -> Result<ConcreteCodegenCallee, E>,
    ) -> Result<ConcreteCodegenCallee, E> {
        kept(&self.callees, call, select)
    }

    /// Returns what the `Self` of a trait stands for in the code that an implementation takes from it.
    pub(in crate::compilation) fn trait_self<E>(
        &self,
        implementation: ImplementationInstanceId,
        find: impl FnOnce() -> Result<GenericSubstitutionId, E>,
    ) -> Result<GenericSubstitutionId, E> {
        kept(&self.trait_selfs, implementation, find)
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

    pub(super) fn specialization<E>(
        &self,
        substitution: GenericSubstitutionId,
        find: impl FnOnce() -> Result<CodegenSpecialization, E>,
    ) -> Result<CodegenSpecialization, E> {
        kept(&self.specializations, substitution, find)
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
