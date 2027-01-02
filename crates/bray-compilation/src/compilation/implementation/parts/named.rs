//! What the `@parts(...)` of a declaration names.

use std::sync::Arc;

use bray_diagnostics::{DiagnosticBag, DiagnosticResult};
use bray_source::SourceSpan;
use bray_symbols::{DeclaredPartsImplementation, NamedTypeSymbolId, TraitSymbolId, TypeData, TypeId};

use crate::compilation::Compilation;
use crate::compilation::binder::{self, binding_query_error};
use crate::compilation::implementation::index::ImplementationHeader;
use crate::compilation::implementation::parts::model::PartsImplementation;
use crate::fact::{CancellationToken, CompilationFactKey, FactQueryError};

/// The traits that a declaration asks for with `@parts(...)`.
#[derive(Clone, Debug, Default, PartialEq)]
pub(in crate::compilation) struct PartTraits {
    /// The place that asks for copies.
    pub(in crate::compilation) copyable: Option<SourceSpan>,
    /// The other traits. A type of another package has no places.
    pub(in crate::compilation) named: Vec<(TraitSymbolId, Option<SourceSpan>)>,
}

impl Compilation {
    /// Returns the traits that the declaration of a type asks for with `@parts(...)`.
    pub(in crate::compilation) fn part_traits(
        &self,
        subject: NamedTypeSymbolId,
        cancellation: &CancellationToken,
    ) -> Result<Arc<DiagnosticResult<PartTraits>>, FactQueryError> {
        let cell = self.state.part_traits.cell(subject);

        cell.get_or_compute(
            &self.state.fact_runtime,
            CompilationFactKey::PartTraits(subject),
            cancellation,
            || {
                if self.is_imported_type(subject)? {
                    let representation = self.declared_type_representation_with_cancellation(subject, cancellation)?;

                    let named = representation
                        .value()
                        .parts_implementations()
                        .iter()
                        .map(|implementation| (implementation.definition(), None))
                        .collect();

                    return Ok(Arc::new(DiagnosticResult::without_diagnostics(PartTraits {
                        copyable: None,
                        named,
                    })));
                }

                let mut diagnostics = DiagnosticBag::new();

                let traits = binder::bind_part_traits(&self.binding_context(cancellation)?, subject, &mut diagnostics)
                    .map_err(binding_query_error)?;

                Ok(Arc::new(DiagnosticResult::new(traits, diagnostics)))
            },
        )
        .cloned()
    }

    /// Whether the `@parts(...)` of a type names `definition`.
    pub(super) fn names_for_parts(
        &self,
        ty: TypeId,
        definition: TraitSymbolId,
        cancellation: &CancellationToken,
    ) -> Result<bool, FactQueryError> {
        let TypeData::Named { definition: ty, .. } = self.semantic_value_store()?.type_data(ty) else {
            return Ok(false);
        };

        Ok(self
            .part_traits(*ty, cancellation)?
            .value()
            .named
            .iter()
            .any(|(named, _)| *named == definition))
    }

    /// Whether one of the implementations for types that get a trait from their parts is for a type. A tuple gets each
    /// trait unless the implementation constructs a value, and another type gets those that its declaration names.
    pub(in crate::compilation::implementation) fn gets_implementation_from_parts(
        &self,
        parts: PartsImplementation,
        ty: TypeId,
        cancellation: &CancellationToken,
    ) -> Result<bool, FactQueryError> {
        let named = parts.named(self.semantic_value_store()?);

        if matches!(self.semantic_value_store()?.type_data(ty), TypeData::Tuple(_)) {
            if !parts.is_for_tuples {
                return Ok(false);
            }

            // A tuple meets a refinement through what the implementation of the refined trait promises.
            let traits = self.implemented_traits(cancellation)?;

            return Ok(traits.value().trait_of(parts.symbol) == Some(named));
        }

        self.names_for_parts(ty, named, cancellation)
    }

    /// Whether the implementation with this header, which fits the form of a type, is for that type.
    pub(in crate::compilation) fn covers_type(
        &self,
        header: &ImplementationHeader,
        ty: TypeId,
        cancellation: &CancellationToken,
    ) -> Result<bool, FactQueryError> {
        if !header.is_for_parts() {
            return Ok(true);
        }

        // An implementation with a wrong header is for no type.
        match self.as_parts_implementation(header.implementation(), cancellation)? {
            Some(parts) => self.gets_implementation_from_parts(parts, ty, cancellation),
            None => Ok(false),
        }
    }

    /// Returns the place that asks for a trait from the parts of a type of this package.
    pub(super) fn part_trait_span(
        &self,
        subject: NamedTypeSymbolId,
        definition: TraitSymbolId,
        cancellation: &CancellationToken,
    ) -> Result<Option<SourceSpan>, FactQueryError> {
        Ok(self
            .part_traits(subject, cancellation)?
            .value()
            .named
            .iter()
            .find(|(named, _)| *named == definition)
            .and_then(|(_, span)| *span))
    }

    /// Returns what other packages have to know about the traits that a type gets from its parts.
    pub(in crate::compilation) fn exported_parts_implementations(
        &self,
        subject: NamedTypeSymbolId,
        cancellation: &CancellationToken,
    ) -> Result<Vec<DeclaredPartsImplementation>, FactQueryError> {
        self.part_traits(subject, cancellation)?
            .value()
            .named
            .iter()
            .map(|(definition, _)| {
                Ok(DeclaredPartsImplementation::new(
                    *definition,
                    self.parts_conditions(subject, *definition, cancellation)?.iter().copied(),
                    self.parts_requirements(subject, *definition, cancellation)?
                        .value()
                        .iter()
                        .copied(),
                ))
            })
            .collect()
    }

    pub(super) fn is_imported_type(&self, subject: NamedTypeSymbolId) -> Result<bool, FactQueryError> {
        Ok(self.symbol_graph()?.symbol_key(subject.into_any()).is_none())
    }
}
