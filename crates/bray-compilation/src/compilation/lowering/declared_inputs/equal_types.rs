use bray_diagnostics::DiagnosticBag;
use bray_symbols::{
    AnySymbolId, CallableSignatureTemplate, CallableSymbolId, ReceiverParameterSignature, TypeExpressionTemplate,
    TypeId,
};

use super::super::borrows::TypeContents;
use crate::compilation::Compilation;
use crate::compilation::binder::ClauseInputs;
use crate::compilation::checker::CompilationCheckerContext;
use crate::compilation::operation::enclosing_generic_constraints;
use crate::fact::{CancellationToken, FactQueryError};

impl Compilation {
    /// Returns the types of a callable's inputs and of its result, or nothing for a result whose type has an error.
    ///
    /// A constraint such as `with(T == View)` says what a type parameter stands for, so its type is `View` here. A type
    /// member such as `(&[T])(Iterable).Cursor` is the type that the known implementation gives it.
    pub(in crate::compilation::lowering) fn declared_types(
        &self,
        callable: CallableSymbolId,
        signature: &CallableSignatureTemplate,
        cancellation: &CancellationToken,
    ) -> Result<(ClauseInputs, Option<TypeId>), FactQueryError> {
        let values = self.semantic_value_store()?;
        let inputs = ClauseInputs::of_signature(signature, values);
        let result = self.resolve_declared_type(signature.result(), cancellation)?;
        let context = self.binding_context(cancellation)?;

        // The check of the declaration reports what is wrong with its constraints.
        let mut reported = DiagnosticBag::new();
        let constraints = enclosing_generic_constraints(&context, callable.into_any(), &mut reported)?;

        let has_equalities = constraints
            .iter()
            .any(|constraint| constraint.type_equality_requirement().is_some());

        let parameters = inputs
            .parameters()
            .iter()
            .map(|parameter| self.resolve_declared_type(parameter, cancellation))
            .collect::<Result<Vec<_>, _>>()?;

        let are_normal = parameters
            .iter()
            .chain([&result])
            .flatten()
            .all(|ty| values.type_is_normal(*ty));

        if !has_equalities && are_normal {
            return Ok((inputs, result));
        }

        let checker = CompilationCheckerContext::new(context).with_type_constraints(&constraints);
        let mut normalizer = bray_checker::TypeNormalizer::new(&checker, None);

        let receiver = match inputs.receiver() {
            Some(receiver) => {
                let subject = self.self_subject(receiver.ty(), cancellation)?;
                let subject = normalizer.normalize_type(subject)?;

                Some(ReceiverParameterSignature::new(receiver.parameter(), subject, receiver.mode()))
            }
            None => None,
        };

        let parameters = inputs
            .parameters()
            .iter()
            .zip(parameters)
            .map(|(written, ty)| match ty {
                Some(ty) => Ok(TypeExpressionTemplate::Resolved(normalizer.normalize_type(ty)?)),
                None => Ok(written.clone()),
            })
            .collect::<Result<Vec<_>, FactQueryError>>()?;

        let result = result.map(|result| normalizer.normalize_type(result)).transpose()?;

        Ok((ClauseInputs::new(receiver, parameters), result))
    }

    /// Returns both sides of the constraints of a declaration, and of the declarations around it, that say what a type is
    /// and name a callable type.
    pub(in crate::compilation::lowering) fn equal_callable_types(
        &self,
        declaration: AnySymbolId,
        cancellation: &CancellationToken,
    ) -> Result<Vec<TypeId>, FactQueryError> {
        let context = self.binding_context(cancellation)?;
        let mut callables = TypeContents::callables();
        let mut types = Vec::new();

        for constraint in enclosing_generic_constraints(&context, declaration, &mut DiagnosticBag::new())? {
            let Some((left, right)) = constraint.type_equality_requirement() else {
                continue;
            };

            for ty in [left, right] {
                if self.may_contain(ty, &mut callables)? {
                    types.push(ty);
                }
            }
        }

        Ok(types)
    }
}
