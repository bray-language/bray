//! What a loop over the parts of a type runs for when the type is known.

use std::sync::Arc;

use bray_binder::BindingQueryContext;
use bray_checker::{ConstantPart, ConstantParts};
use bray_diagnostics::DiagnosticResult;
use bray_symbols::{
    CheckedConstraintKind, ConstantPlaceStep, ConstraintReference, DeclaredStorageShape, GenericArgument,
    GenericOwnerId, GenericSubstitutionId, ImplementationSymbolId, SatisfiedConstraint, SymbolOrdinal, TypeData,
    TypeId, UnionVariantSymbolId,
};

use crate::compilation::Compilation;
use crate::compilation::binder::binding_query_error;
use crate::compilation::implementation::parts::model::PartsImplementation;
use crate::fact::{CancellationToken, FactQueryError};

/// What the copies of a loop over the parts of a type say about the part.
#[derive(Debug)]
pub(in crate::compilation) struct PartCopies {
    /// The arguments that replace the parameter for a part with another type, which is the same for every type.
    pub(in crate::compilation) probe: GenericSubstitutionId,
    /// The parts in declaration order.
    pub(in crate::compilation) parts: Vec<PartCopy>,
    /// The variants in declaration order when the type is a union.
    pub(in crate::compilation) variants: Option<Arc<[UnionVariantSymbolId]>>,
}

impl PartCopies {
    /// Returns the cases of the type, each with its parts. A struct or a tuple has one.
    pub(in crate::compilation) fn cases(
        &self,
    ) -> impl Iterator<Item = (Option<UnionVariantSymbolId>, impl Iterator<Item = &PartCopy>)> {
        let variants = match &self.variants {
            Some(variants) => variants.iter().copied().map(Some).collect::<Vec<_>>(),
            None => vec![None],
        };

        variants.into_iter().map(|variant| {
            let parts = self.parts.iter().filter(move |part| part.place.variant == variant);

            (variant, parts)
        })
    }
}

/// What a copy of the body of a loop over parts says about its part.
#[derive(Clone, Copy, Debug)]
pub(in crate::compilation) struct PartCopy {
    pub(in crate::compilation) place: PartPlace,
    pub(in crate::compilation) ty: TypeId,
    /// The arguments that replace the parameter for a part and choose what satisfies its constraint. Other parameters
    /// keep their names.
    pub(in crate::compilation) substitution: GenericSubstitutionId,
}

/// Where a part is in its value.
#[derive(Clone, Copy, Debug)]
pub(in crate::compilation) struct PartPlace {
    /// The variant of a union that has the part.
    pub(in crate::compilation) variant: Option<UnionVariantSymbolId>,
    /// The position of the part in its variant or in the struct.
    pub(in crate::compilation) position: u32,
    /// How a constant value reaches the part, if that is visible.
    step: Option<ConstantPlaceStep>,
}

/// Where the parts of a type are, and the variants of a union.
type PartPlaces = (Vec<PartPlace>, Option<Arc<[UnionVariantSymbolId]>>);

impl Compilation {
    /// Returns what a loop needs whose cursor is `cursor` in code with the arguments `arguments`.
    pub(in crate::compilation) fn part_copies(
        &self,
        cursor: TypeId,
        arguments: GenericSubstitutionId,
        cancellation: &CancellationToken,
    ) -> Result<DiagnosticResult<PartCopies>, FactQueryError> {
        let values = self.semantic_value_store()?;

        let TypeData::Named { substitution, .. } = values.type_data(cursor) else {
            panic!("the cursor over the parts of a value is a struct: {cursor:?}");
        };

        let part = values
            .generic_substitution_data(*substitution)
            .bindings()
            .first()
            .map(|binding| binding.argument());

        let Some(GenericArgument::Type(part)) = part else {
            panic!("the first argument of a cursor over parts is the type of a part: {cursor:?}");
        };

        let TypeData::TypeParameter(part) = *values.type_data(part) else {
            panic!("a loop over parts has a parameter for the type of a part, not {part:?}");
        };

        let symbol = self
            .binding_context(cancellation)?
            .containing_symbol(part.into())
            .map_err(binding_query_error)?
            .and_then(ImplementationSymbolId::try_from_any)
            .unwrap_or_else(|| panic!("the parameter {part:?} for a part belongs to an implementation"));

        let parts = self
            .as_parts_implementation(symbol, cancellation)?
            .unwrap_or_else(|| panic!("{symbol:?} is for types that get a trait from their parts"));

        let whole = parts.whole_type(values, arguments);

        let (requirements, diagnostics) = self
            .instantiated_parts_requirements(parts, arguments, cancellation)?
            .into_parts();

        let mut copies = Vec::with_capacity(requirements.len());

        let (places, variants) = self.part_places(whole, cancellation)?;

        assert_eq!(places.len(), requirements.len(), "every part of {whole:?} has one requirement");

        for (requirement, place) in requirements.into_iter().zip(places) {
            let ty = requirement.subject();

            // The implementation still has parameters that only its use decides, such as a sink.
            let application = values.substitute_trait_application(requirement.trait_application(), arguments)?;
            let replaced = parts.with_part(values, parts.identity(), ty)?;

            let copy = |substitution| PartCopy { place, ty, substitution };

            let Some(choice) = values.stated_choice(application) else {
                copies.push(copy(replaced));

                continue;
            };

            let choices = self
                .part_constraints(parts, symbol, replaced, cancellation)?
                .into_iter()
                // The nested choices are shared.
                .map(|constraint| SatisfiedConstraint::new(constraint, choice.clone()));

            // The data is shared.
            let data = values.generic_substitution_data(replaced).clone().with_choices(choices);

            copies.push(copy(values.intern_generic_substitution(data)?));
        }

        let copies = PartCopies {
            probe: parts.with_part(values, parts.identity(), whole)?,
            parts: copies,
            variants,
        };

        Ok(DiagnosticResult::new(copies, diagnostics))
    }

    /// Returns the parts that a loop over the parts of a constant value runs for.
    pub(in crate::compilation) fn constant_parts(
        &self,
        cursor: TypeId,
        arguments: GenericSubstitutionId,
        cancellation: &CancellationToken,
    ) -> Result<DiagnosticResult<Arc<ConstantParts>>, FactQueryError> {
        let (copies, diagnostics) = self.part_copies(cursor, arguments, cancellation)?.into_parts();

        let parts = copies.parts.iter().map(|part| ConstantPart {
            variant: part.place.variant,
            step: part.place.step,
            ty: part.ty,
            substitution: part.substitution,
        });

        Ok(DiagnosticResult::new(parts.collect(), diagnostics))
    }

    /// Returns where the parts of a type are, and the variants of a union.
    fn part_places(&self, whole: TypeId, cancellation: &CancellationToken) -> Result<PartPlaces, FactQueryError> {
        let definition = match self.semantic_value_store()?.type_data(whole) {
            TypeData::Named { definition, .. } => *definition,
            TypeData::Tuple(elements) => {
                let places = (0..)
                    .take(elements.len())
                    .map(|position| PartPlace {
                        variant: None,
                        position,
                        step: Some(ConstantPlaceStep::TupleElement(SymbolOrdinal::new(position))),
                    })
                    .collect();

                return Ok((places, None));
            }
            ty => panic!("only a struct, a union or a tuple has parts, not {ty:?}"),
        };

        let representation = self.declared_type_representation_with_cancellation(definition, cancellation)?;

        Ok(match representation.value().storage() {
            DeclaredStorageShape::Structure(members) => {
                let places = members.iter().zip(0..).map(|(member, position)| PartPlace {
                    variant: None,
                    position,
                    step: member.field().map(ConstantPlaceStep::StructField),
                });

                (places.collect(), None)
            }
            DeclaredStorageShape::Union(variants) => {
                let places = variants.iter().flat_map(|variant| {
                    variant.members().iter().zip(0..).map(|(member, position)| PartPlace {
                        variant: Some(variant.variant()),
                        position,
                        step: member.field().map(ConstantPlaceStep::UnionPayloadField),
                    })
                });

                let variants = variants.iter().map(|variant| variant.variant());

                (places.collect(), Some(variants.collect()))
            }
        })
    }

    /// Returns the constraints of an implementation that are about a part.
    fn part_constraints(
        &self,
        parts: PartsImplementation,
        symbol: ImplementationSymbolId,
        arguments: GenericSubstitutionId,
        cancellation: &CancellationToken,
    ) -> Result<Vec<ConstraintReference>, FactQueryError> {
        let values = self.semantic_value_store()?;
        let owner = GenericOwnerId::try_new(symbol.into_any()).expect("an implementation can be generic");

        let requirements = self.constraint_requirements(owner, arguments, cancellation)?;

        let constraints = requirements.value().iter().filter(|requirement| {
            let constraint = CheckedConstraintKind::TraitSatisfaction {
                subject: requirement.constraint.subject(),
                application: requirement.constraint.trait_application(),
            };

            parts.constrains_part(values, &constraint)
        });

        Ok(constraints
            .map(|requirement| ConstraintReference::new(owner, requirement.position))
            .collect())
    }
}
