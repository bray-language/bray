//! Open code of this package with the implementations that satisfy its requirements.

use std::collections::BTreeMap;

use bray_bound_tree::CheckedTemplate;
use bray_symbols::{
    AnySymbolId, CallableInstanceId, ConstantTermData, ConstantTermId, ConstantValueId, GenericOwnerId,
    GenericSubstitutionId, IdMap, ImplementationInstanceId, ImplementationRequirementKey, SemanticReference,
    SemanticSymbol, SemanticValue, SemanticValueStore, StaticReferenceId, SymbolIds, TraitApplicationId, TypeData,
    TypeId,
};

use crate::compilation::Compilation;
use crate::compilation::binder::binding_query_error;
use crate::fact::{CancellationToken, FactQueryError};

impl Compilation {
    /// Returns the map that states what satisfies every requirement of the open values of a declaration, so that the
    /// arguments that replace the generic parameters bring their implementations along. What another package declares
    /// already states them.
    pub(in crate::compilation) fn stating_map<'a>(
        &'a self,
        declaration: AnySymbolId,
        cancellation: &'a CancellationToken,
    ) -> Result<Option<StatingMap<'a>>, FactQueryError> {
        let imported = self
            .binding_context(cancellation)?
            .imported_semantic_address(declaration)
            .map_err(binding_query_error)?;

        if imported.is_some() {
            return Ok(None);
        }

        Ok(Some(StatingMap {
            compilation: self,
            values: self.semantic_value_store()?,
            scope: self.constraining_scope(declaration, cancellation)?,
            cancellation,
            types: BTreeMap::new(),
        }))
    }
}

/// States what satisfies each requirement of an open value.
pub(in crate::compilation) struct StatingMap<'a> {
    compilation: &'a Compilation,
    values: &'a SemanticValueStore,
    scope: Option<GenericOwnerId>,
    cancellation: &'a CancellationToken,
    /// Values share their parts, so walking each occurrence can take exponential time.
    types: BTreeMap<TypeId, TypeId>,
}

impl StatingMap<'_> {
    /// States what a use of a trait's member through `requirement` satisfies the constraints of the member with.
    pub(in crate::compilation) fn member(
        &mut self,
        member: GenericSubstitutionId,
        requirement: ImplementationRequirementKey,
    ) -> Result<GenericSubstitutionId, FactQueryError> {
        let member = self
            .compilation
            .stated_member_use(member, requirement, self.scope, self.cancellation)?;

        self.substitution(&member)
    }

    /// States what satisfies the requirements of a template, also those of closed uses, because another package can read
    /// the template.
    pub(in crate::compilation) fn template(
        &mut self,
        template: CheckedTemplate,
    ) -> Result<CheckedTemplate, FactQueryError> {
        self.compilation
            .stated_member_template(template, self.scope, self.cancellation)?
            .map_ids(self)
    }

    fn is_closed(&self, reference: SemanticReference) -> bool {
        !self.values.is_generic(reference)
    }
}

impl IdMap<SymbolIds, SymbolIds> for StatingMap<'_> {
    type Error = FactQueryError;

    fn ty(&mut self, id: &TypeId) -> Result<TypeId, Self::Error> {
        if self.is_closed(SemanticReference::Type(*id)) {
            return Ok(*id);
        }

        if let Some(ty) = self.types.get(id) {
            return Ok(*ty);
        }

        let ty = match self.values.type_data(*id) {
            TypeData::TypeValuedMemberProjection { subject, application, member } => {
                let requirement =
                    self.implementation_requirement(&ImplementationRequirementKey::new(*subject, *application))?;

                TypeData::TypeValuedMemberProjection {
                    subject: requirement.subject(),
                    application: requirement.trait_application(),
                    member: *member,
                }
            }
            data => data.map_ids(self)?,
        };

        let ty = self.values.intern_type(ty)?;

        self.types.insert(*id, ty);

        Ok(ty)
    }

    fn constant_value(&mut self, id: &ConstantValueId) -> Result<ConstantValueId, Self::Error> {
        if self.is_closed(SemanticReference::ConstantValue(*id)) {
            return Ok(*id);
        }

        let value = self.values.constant_value_data(*id).map_ids(self)?;

        Ok(self.values.intern_constant_value(value)?)
    }

    fn constant_term(&mut self, id: &ConstantTermId) -> Result<ConstantTermId, Self::Error> {
        if self.is_closed(SemanticReference::ConstantTerm(*id)) {
            return Ok(*id);
        }

        let term = self.values.constant_term_data(*id);

        let term: ConstantTermData = match self.compilation.stated_member_term(term, self.scope, self.cancellation)? {
            Some(stated) => stated.map_ids(self)?,
            None => term.map_ids(self)?,
        };

        Ok(self.values.intern_constant_term(term)?)
    }

    fn substitution(&mut self, id: &GenericSubstitutionId) -> Result<GenericSubstitutionId, Self::Error> {
        if self.is_closed(SemanticReference::Substitution(*id)) {
            return Ok(*id);
        }

        let choices = self.compilation.stated_choices(*id, self.scope, self.cancellation)?;
        let substitution = self.values.generic_substitution_data(*id).map_ids(self)?;

        Ok(self.values.intern_generic_substitution(substitution.with_choices(choices))?)
    }

    fn trait_application(&mut self, id: &TraitApplicationId) -> Result<TraitApplicationId, Self::Error> {
        let application = self.values.trait_application_data(*id).map_ids(self)?;

        Ok(self.values.intern_trait_application(application)?)
    }

    fn callable_instance(&mut self, id: &CallableInstanceId) -> Result<CallableInstanceId, Self::Error> {
        let callable = self.values.callable_instance_data(*id).map_ids(self)?;

        Ok(self.values.intern_callable_instance(callable)?)
    }

    fn implementation_instance(
        &mut self,
        id: &ImplementationInstanceId,
    ) -> Result<ImplementationInstanceId, Self::Error> {
        let implementation = self.values.implementation_instance_data(*id).map_ids(self)?;

        Ok(self.values.intern_implementation_instance(implementation)?)
    }

    fn implementation_requirement(
        &mut self,
        id: &ImplementationRequirementKey,
    ) -> Result<ImplementationRequirementKey, Self::Error> {
        // What satisfies a requirement about closed types is the same everywhere in this package.
        if self.is_closed(SemanticReference::ImplementationRequirement(*id)) {
            return Ok(*id);
        }

        let stated = self.compilation.stated_requirement(*id, self.scope, self.cancellation)?;

        Ok(ImplementationRequirementKey::new(
            self.ty(&stated.subject())?,
            self.trait_application(&stated.trait_application())?,
        ))
    }

    fn symbol<S: SemanticSymbol>(&mut self, id: &S) -> Result<S, Self::Error> {
        Ok(*id)
    }

    fn static_reference(&mut self, id: &StaticReferenceId) -> Result<StaticReferenceId, Self::Error> {
        let selection = self.values.static_reference(*id).map_ids(self)?;

        Ok(self.values.intern_static_reference(selection)?)
    }
}
