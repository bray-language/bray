//! What the built-in functions tell about a value: the names of its type, its variant and its parts.

use bray_checker::{ConstantEvaluationUsage, EvaluatedConstantCall};
use bray_compiler_known::{ImplementationHook, RepresentationRole};
use bray_diagnostics::DiagnosticResult;
use bray_lowering::DescribedCase;
use bray_symbols::{
    AnySymbolId, CallablePosition, ConstantValueData, ConstantValueId, ConstantValueKind, DeclaredStorageShape,
    IntegerConstant, SymbolName, TypeData, TypeId,
};

use crate::compilation::Compilation;
use crate::compilation::binder::binding_query_error;
use crate::fact::{CancellationToken, FactQueryError};

impl Compilation {
    /// Returns what the function with `hook` tells about the values of a type, or about what a borrow reaches. There is no
    /// case for a type that the function tells nothing about, such as the variant of a struct. The values of a union
    /// without a stored tag don't tell their variant either.
    pub(in crate::compilation) fn described_cases(
        &self,
        hook: ImplementationHook,
        ty: TypeId,
        result: TypeId,
        cancellation: &CancellationToken,
    ) -> Result<Vec<DescribedCase>, FactQueryError> {
        let values = self.semantic_value_store()?;

        let TypeData::Named { definition, .. } = *values.type_data(values.unborrowed_type(ty)) else {
            return Ok(Vec::new());
        };

        let text = |name: Option<SymbolName>| match name {
            Some(name) => self.described(result, ConstantValueKind::string(name.as_str())),
            None => self.nothing_described(result),
        };

        let member = |field: Option<AnySymbolId>, hidden: Option<&SymbolName>| {
            text(match field {
                Some(field) => self.part_name(field, cancellation)?,
                // The name is shared.
                None => hidden.cloned(),
            })
        };

        if hook == ImplementationHook::TypeName {
            let representation = self
                .available_compiler_known_symbols()
                .type_representation(values, values.unborrowed_type(ty));

            let name = if representation == Some(RepresentationRole::Unit) {
                // A keyword names this type, and its declaration has no name that a program can write.
                self.described(result, ConstantValueKind::string("unit"))?
            } else {
                text(self.declared_name(definition.into_any(), cancellation)?)?
            };

            return Ok(vec![DescribedCase { variant: None, results: vec![name] }]);
        }

        let representation = self.declared_type_representation_with_cancellation(definition, cancellation)?;

        if representation.value().is_tagless_union() {
            return Ok(Vec::new());
        }

        match (hook, representation.value().storage()) {
            (ImplementationHook::PartName, DeclaredStorageShape::Structure(members)) => {
                let results = members
                    .iter()
                    .map(|part| member(part.field().map(Into::into), part.hidden_name()))
                    .collect::<Result<_, _>>()?;

                Ok(vec![DescribedCase { variant: None, results }])
            }
            (_, DeclaredStorageShape::Structure(_)) => Ok(Vec::new()),
            (_, DeclaredStorageShape::Union(variants)) => (0..)
                .zip(variants.iter())
                .map(|(index, variant)| {
                    let results = match hook {
                        ImplementationHook::VariantIndex => {
                            vec![self.described(result, ConstantValueKind::Integer(IntegerConstant::from_u64(index)))?]
                        }
                        ImplementationHook::VariantName => {
                            vec![text(
                                self.declared_name(variant.variant().into(), cancellation)?,
                            )?]
                        }
                        ImplementationHook::PartName => variant
                            .members()
                            .iter()
                            .map(|part| member(part.field().map(Into::into), part.hidden_name()))
                            .collect::<Result<_, _>>()?,
                        hook => panic!("{hook:?} doesn't describe a value"),
                    };

                    Ok(DescribedCase { variant: Some(variant.variant()), results })
                })
                .collect(),
        }
    }

    /// Returns the result of a function that has nothing to tell about a value.
    pub(in crate::compilation) fn nothing_described(&self, result: TypeId) -> Result<ConstantValueId, FactQueryError> {
        let absent = ConstantValueData::new(result, ConstantValueKind::NullableAbsent);

        Ok(self.semantic_value_store()?.intern_constant_value(absent)?)
    }

    fn described(&self, result: TypeId, kind: ConstantValueKind) -> Result<ConstantValueId, FactQueryError> {
        let values = self.semantic_value_store()?;

        let &TypeData::Nullable(ty) = values.type_data(result) else {
            panic!("the description of a value is nullable, not {result:?}");
        };

        let value = values.intern_constant_value(ConstantValueData::new(ty, kind))?;

        Ok(values.intern_constant_value(ConstantValueData::new(result, ConstantValueKind::NullablePresent(value)))?)
    }

    /// Returns the name that a construction writes for a field. A payload field with `pos` has none.
    pub(in crate::compilation) fn part_name(
        &self,
        field: AnySymbolId,
        cancellation: &CancellationToken,
    ) -> Result<Option<SymbolName>, FactQueryError> {
        if let AnySymbolId::UnionPayloadField(field) = field {
            let context = self.binding_context(cancellation)?;

            let field = context.union_payload_field(field).map_err(binding_query_error)?;

            if field.is_some_and(|field| field.position() == CallablePosition::PositionalOrNamed) {
                return Ok(None);
            }
        }

        self.declared_name(field, cancellation)
    }

    /// Returns the name of a declaration that is a member of another one.
    fn declared_name(
        &self,
        symbol: AnySymbolId,
        cancellation: &CancellationToken,
    ) -> Result<Option<SymbolName>, FactQueryError> {
        Ok(self
            .binding_context(cancellation)?
            .member_name(symbol)
            .map_err(binding_query_error)?
            .cloned())
    }

    /// Evaluates a function that describes a value, if what it tells about the value is known.
    pub(super) fn description_constant_call(
        &self,
        hook: ImplementationHook,
        arguments: &[ConstantValueId],
        result: TypeId,
        cancellation: &CancellationToken,
    ) -> Result<DiagnosticResult<Option<EvaluatedConstantCall>>, FactQueryError> {
        let values = self.semantic_value_store()?;

        let [value, position @ ..] = arguments else {
            panic!("a description is about a value, not {arguments:?}");
        };

        let value = values.constant_value_data(values.observed_constant_value(*value));
        let cases = self.described_cases(hook, value.ty(), result, cancellation)?;

        let case = match value.kind() {
            ConstantValueKind::Union { variant, .. } => cases
                .iter()
                .find(|case| case.variant.is_none_or(|described| described == *variant)),
            // The value of a static isn't known here, so its variant isn't either.
            _ if cases.iter().any(|case| case.variant.is_some()) => {
                return Ok(DiagnosticResult::without_diagnostics(None));
            }
            _ => cases.first(),
        };

        let position = match position {
            [] => Some(0),
            [position] => match values.constant_value_data(values.observed_constant_value(*position)).kind() {
                ConstantValueKind::Integer(position) => position.to_u64(),
                _ => return Ok(DiagnosticResult::without_diagnostics(None)),
            },
            _ => panic!("a description is about one part, not {arguments:?}"),
        };

        let described = position
            .and_then(|position| usize::try_from(position).ok())
            .and_then(|position| case?.results.get(position).copied());

        let described = match described {
            Some(described) => described,
            None => self.nothing_described(result)?,
        };

        Ok(DiagnosticResult::without_diagnostics(Some(EvaluatedConstantCall::new(
            described,
            ConstantEvaluationUsage::new(0, bray_symbols::TargetInputs::EMPTY),
        ))))
    }
}
