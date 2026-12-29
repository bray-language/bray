use std::collections::BTreeSet;

use bray_diagnostics::DiagnosticResult;
use bray_package_interface::{ImportedInterfaceSymbolResolver, ImportedSemantics};
use bray_symbols::{ImportedInterfaceId, ImportedSymbolSkeleton};

use super::construction::semantic_content_diagnostics;
use crate::fact::{CancellationToken, FactQueryError};
use crate::request::DependencyInterfaceInput;

impl super::super::Compilation {
    pub(super) fn intern_imported_semantics(
        &self,
        interface: ImportedInterfaceId,
        input: &DependencyInterfaceInput,
        decoded: bray_package_interface::InterfaceSemantics,
        skeleton: &ImportedSymbolSkeleton,
        cancellation: &CancellationToken,
    ) -> Result<DiagnosticResult<Option<ImportedSemantics>>, FactQueryError> {
        cancellation.check()?;

        let resolver = self.imported_symbol_resolver(interface, skeleton, cancellation)?;

        let semantic_values = self.semantic_value_store()?;

        // Only the choices of generic instances depend on what participates.
        let participation = decoded
            .states_choices()
            .then(|| self.participating_implementations(cancellation))
            .transpose()?;

        let nothing = BTreeSet::new();
        let participating = participation.as_ref().map_or(&nothing, |set| set.value().identities());

        cancellation.check()?;

        match decoded.intern(semantic_values, &resolver, participating) {
            Ok(semantics) => Ok(DiagnosticResult::without_diagnostics(Some(semantics))),
            Err(error) => Ok(DiagnosticResult::new(None, semantic_content_diagnostics(error, input))),
        }
    }

    pub(in crate::compilation) fn imported_symbol_resolver<'a>(
        &'a self,
        interface: ImportedInterfaceId,
        skeleton: &'a ImportedSymbolSkeleton,
        cancellation: &CancellationToken,
    ) -> Result<ImportedInterfaceSymbolResolver<'a>, FactQueryError> {
        let interfaces = self
            .loaded_interface_views(cancellation)?
            .expect("constructed imported skeleton must have loaded interface views");

        let current = interfaces
            .iter()
            .copied()
            .find(|loaded| loaded.interface() == interface)
            .unwrap_or_else(|| panic!("constructed imported skeleton must contain {interface:?}"));

        Ok(ImportedInterfaceSymbolResolver::new(
            current,
            interfaces,
            skeleton,
            self.compiler_known_provider().symbol_keys(),
        ))
    }
}
