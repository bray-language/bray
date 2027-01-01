use std::collections::BTreeSet;
use std::sync::Arc;

use bray_binder::{BindingQueryContext, SymbolQueryProvider, can_access_symbol};
use bray_diagnostics::DiagnosticResult;
use bray_symbols::{
    AnySymbolId, ImplementationSymbolId, ImportedSymbolSkeleton, ModuleOwnerId, ModuleSurface, ModuleSurfaceQuery,
    ModuleSymbolId, NameAccess, SymbolOrigin, SymbolQueryRequest,
};

use crate::compilation::binder::{CompilationBindingContext, binding_query_error};
use crate::fact::FactQueryError;

/// Finds the trait implementations of other packages that a `using` declaration covers.
pub(super) struct CoveredImplementations<'context, 'compilation> {
    context: &'context CompilationBindingContext<'compilation>,
}

impl<'context, 'compilation> CoveredImplementations<'context, 'compilation> {
    pub(super) const fn new(context: &'context CompilationBindingContext<'compilation>) -> Self {
        Self { context }
    }

    /// Returns the implementations that a path to `target` covers. A module covers what it and its descendants declare
    /// or re-export, and a package covers all its modules. A declaration that is no implementation covers none.
    pub(super) fn by(
        &self,
        target: AnySymbolId,
        access: NameAccess,
    ) -> Result<BTreeSet<ImplementationSymbolId>, FactQueryError> {
        let mut implementations = BTreeSet::new();
        let mut visited = BTreeSet::new();
        let mut pending = vec![target];

        while let Some(target) = pending.pop() {
            let modules = match target {
                AnySymbolId::NamedTraitImplementation(implementation) => {
                    // The implementations of this package participate without a `using`.
                    if self.context.symbols().symbol_key(target).is_none() {
                        implementations.insert(ImplementationSymbolId::from(implementation));
                    }

                    continue;
                }
                AnySymbolId::Module(module) => self.module_with_descendants(module)?,
                AnySymbolId::Package(package) => self.modules_of(package.into(), &[])?,
                _ => continue,
            };

            for module in modules {
                if visited.insert(module) && self.is_accessible(module.into(), access)? {
                    self.add_declared(module, access, &mut implementations)?;

                    pending.extend(self.re_exports(module, access)?);
                }
            }
        }

        Ok(implementations)
    }

    fn module_with_descendants(&self, module: ModuleSymbolId) -> Result<Vec<ModuleSymbolId>, FactQueryError> {
        let imported = self.context.imported_symbols().map_err(binding_query_error)?;

        let record = self
            .context
            .symbols()
            .module(module)
            .or_else(|| imported.and_then(|imported| imported.module(module)))
            .expect("a used module has a record");

        let path = record.path().segments().collect::<Vec<_>>();

        self.modules_of(record.owner(), &path)
    }

    /// Returns the modules of a package whose paths start with `path`.
    fn modules_of(&self, owner: ModuleOwnerId, path: &[&str]) -> Result<Vec<ModuleSymbolId>, FactQueryError> {
        let imported = self.context.imported_symbols().map_err(binding_query_error)?;
        let imported = imported.into_iter().flat_map(ImportedSymbolSkeleton::modules);

        Ok(self
            .context
            .symbols()
            .modules()
            .iter()
            .chain(imported)
            .filter(|module| {
                module.owner() == owner
                    && module.path().segments().len() >= path.len()
                    && module.path().segments().zip(path).all(|(left, right)| left == *right)
            })
            .map(|module| module.id())
            .collect())
    }

    /// Adds the accessible trait implementations that a module of another package declares.
    fn add_declared(
        &self,
        module: ModuleSymbolId,
        access: NameAccess,
        implementations: &mut BTreeSet<ImplementationSymbolId>,
    ) -> Result<(), FactQueryError> {
        let imported = self.context.imported_symbols().map_err(binding_query_error)?;

        let Some(module) = imported.and_then(|imported| imported.module(module)) else {
            return Ok(());
        };

        let named = module.named_trait_implementations().iter().copied().map(Into::into);
        let unnamed = module.unnamed_trait_implementations().iter().copied().map(Into::into);

        for implementation in named.chain(unnamed) {
            let implementation: ImplementationSymbolId = implementation;

            if self.is_accessible(implementation.into_any(), access)? {
                implementations.insert(implementation);
            }
        }

        Ok(())
    }

    /// Returns what a module re-exports to a reference with `access`.
    fn re_exports(&self, module: ModuleSymbolId, access: NameAccess) -> Result<Vec<AnySymbolId>, FactQueryError> {
        if self.context.symbols().module(module).is_some() {
            return Ok(module_surface(self.context, module)?
                .value()
                .re_exports()
                .iter()
                .filter(|export| access.allows(export.visibility(), SymbolOrigin::Source))
                .map(|export| export.target())
                .collect());
        }

        let imported = self
            .context
            .imported_symbols()
            .map_err(binding_query_error)?
            .expect("a module of another package has imported symbols");

        Ok(imported
            .re_exports(module)
            .filter(|(_, visibility)| access.allows(*visibility, SymbolOrigin::Imported))
            .map(|(target, _)| target)
            .collect())
    }

    fn is_accessible(&self, symbol: AnySymbolId, access: NameAccess) -> Result<bool, FactQueryError> {
        let imported = self.context.imported_symbols().map_err(binding_query_error)?;

        Ok(can_access_symbol(Some(self.context.symbols()), imported, symbol, access))
    }
}

pub(super) fn module_surface(
    context: &CompilationBindingContext<'_>,
    module: ModuleSymbolId,
) -> Result<Arc<DiagnosticResult<ModuleSurface>>, FactQueryError> {
    context
        .resolve_symbol_query(SymbolQueryRequest::<ModuleSurfaceQuery>::new(module))
        .map_err(binding_query_error)
}
