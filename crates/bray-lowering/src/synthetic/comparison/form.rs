use bray_bound_tree::{CheckedMemoryOperationKind, StorageProtocolCall};
use bray_compiler_known::{ImplementationHook, RepresentationRole};
use bray_ir::{
    MirBinaryOperator, MirBlockId, MirBlockKind, MirEdge, MirMemoryOperation, MirNullableQuery, MirNullableQueryKind,
    MirOperand, MirOperationKind, MirPatternPredicate, MirPlace, MirProjectionKind, MirSourceAnchor, MirStorageKind,
    MirTargetContract, MirTerminatorKind, MirUnit, MirUnitBuilder, MirUnitId,
};
use bray_symbols::{
    AvailableCompilerKnownSymbols, CallableInstanceData, ImplementationRequirementKey, NamedTypeSymbolId,
    SemanticValueStore, StructSymbolId, SymbolOrdinal, TypeData, TypeId, UnionVariantSymbolId,
};

use super::body::{Body, Decided};
use crate::SyntheticLoweringError;

/// The trait function of a type form's part that a built-in comparison of the form calls, and the constraint of the
/// implementation that supplies the part's implementation.
#[derive(Clone, Copy, Debug)]
pub struct TypeFormPart {
    /// The `equals` or `compare` function of the part's trait.
    pub member: CallableInstanceData,
    /// The constraint that the part's implementation satisfies, such as `T: Equatable<T>`.
    pub requirement: ImplementationRequirementKey,
}

/// What a built-in comparison knows of its type besides the parts.
#[derive(Clone, Debug)]
pub enum ComparedForm {
    /// The variants of a union in declaration order, each with the number of its payload fields.
    Union(Vec<(UnionVariantSymbolId, usize)>),
    /// A box, which reaches its contents through its storage policy's shared borrow.
    Box(StorageProtocolCall),
    /// The type says everything about itself.
    Other,
}

/// Builds the body of a built-in `equals` or `compare` for a nullable type, an array, a slice, a box, a borrow, a tuple
/// or for a struct or a union that gets the function from its parts. The body compares the parts from left to right
/// through `parts` and stops at the first pair that decides the result. `compare` returns no value as soon as a pair has
/// no order. A tuple has one part for each element, a struct has one for each field and a union has one for each payload
/// field of its variants, in declaration order. Every other type form has one part.
#[expect(
    clippy::too_many_arguments,
    reason = "the body joins the semantic stores, its checked callable types, its target and the parts it \
              compares"
)]
pub fn lower_type_form_comparison(
    values: &SemanticValueStore,
    symbols: &AvailableCompilerKnownSymbols,
    unit: MirUnitId,
    callable: CallableInstanceData,
    hook: ImplementationHook,
    parameters: &[TypeId],
    result: TypeId,
    target: &MirTargetContract,
    parts: &[TypeFormPart],
    form: ComparedForm,
) -> Result<MirUnit, SyntheticLoweringError> {
    let source = MirSourceAnchor::CompilerProvidedCallable(callable.definition());

    let mut builder = MirUnitBuilder::for_compiler_provided_callable(
        bray_mir_construction::MirConstructionCapability::obtain(),
        unit,
        callable.definition(),
        target.clone(),
    );

    let entry = builder
        .push_block(source.clone(), MirBlockKind::Ordinary)
        .map_err(SyntheticLoweringError::Capacity)?;

    let [left, right] = <[TypeId; 2]>::try_from(parameters).expect("a type form comparison has two operands");

    let [left, right] = [(0, left), (1, right)].map(|(ordinal, ty)| {
        builder
            .push_storage(source.clone(), MirStorageKind::Parameter(ordinal), ty)
            .map(|storage| MirPlace::new(storage, [], ty))
            .map_err(SyntheticLoweringError::Capacity)
    });

    let representation = |role| {
        let symbol = symbols
            .representation_symbol::<StructSymbolId>(role)
            .unwrap_or_else(|| panic!("a type form comparison has the {role:?} representation"));

        values
            .intern_non_generic_named_type(NamedTypeSymbolId::Struct(symbol))
            .map_err(SyntheticLoweringError::SemanticValue)
    };

    let (left, right) = (left?, right?);

    if compares_bytes(values, symbols, hook, left.ty()) {
        super::super::operator::lower_text(&mut builder, values, &source, entry, hook, &[left, right], result)?;

        return Ok(builder.finish(entry));
    }

    let (ordering, compared) = match hook {
        ImplementationHook::TypeFormEquals => (None, result),
        ImplementationHook::TypeFormCompare => {
            let representation = symbols
                .ordering_representation()
                .expect("a comparison body has the `Ordering` representation");

            // The parts are compared through the trait, which returns `Ordering?`. A total order has a value for each pair.
            let (ordering, compared) = match values.type_data(result) {
                TypeData::Nullable(ordering) => (*ordering, result),
                _ => {
                    let compared = values
                        .intern_type(TypeData::Nullable(result))
                        .map_err(SyntheticLoweringError::SemanticValue)?;

                    (result, compared)
                }
            };

            (Some((representation, ordering)), compared)
        }
        _ => panic!("{hook:?} isn't a type form comparison"),
    };

    let mut body = Body {
        builder: &mut builder,
        values,
        symbols,
        source,
        boolean: representation(RepresentationRole::ScalarBool)?,
        length: representation(RepresentationRole::ScalarUsize)?,
        report: representation(RepresentationRole::PanicReport)?,
        result: compared,
        is_total: compared != result,
        ordering,
        parts,
    };

    body.lower(entry, left, right, form)?;

    Ok(builder.finish(entry))
}

/// Whether comparing the bytes in memory compares two arrays or slices behind borrows of type `operand`.
///
/// Two integers, characters or Boolean values are equal exactly when their bytes are. Only elements of one byte without
/// a sign also have the order of their bytes.
fn compares_bytes(
    values: &SemanticValueStore,
    symbols: &AvailableCompilerKnownSymbols,
    hook: ImplementationHook,
    operand: TypeId,
) -> bool {
    use RepresentationRole::{ScalarBool, ScalarChar, ScalarU8};

    let TypeData::Borrow { target, .. } = *values.type_data(operand) else {
        panic!("a type form comparison borrows its operands, not {operand:?}");
    };

    let (TypeData::Array { element, .. } | TypeData::Slice(element)) = *values.type_data(target) else {
        return false;
    };

    symbols.type_representation(values, element).is_some_and(|element| match hook {
        ImplementationHook::TypeFormEquals => {
            matches!(element, ScalarBool | ScalarChar) || element.integer_representation().is_some()
        }
        _ => matches!(element, ScalarBool | ScalarU8),
    })
}

impl Body<'_> {
    pub(super) fn lower(
        &mut self,
        entry: MirBlockId,
        left: MirPlace,
        right: MirPlace,
        form: ComparedForm,
    ) -> Result<(), SyntheticLoweringError> {
        let [left_form, right_form] = [&left, &right].map(|place| self.borrowed(place.ty()));

        match (self.values.type_data(left_form), self.values.type_data(right_form)) {
            (TypeData::Borrow { target: left_part, .. }, TypeData::Borrow { target: right_part, .. }) => {
                let left_value = left.project(MirProjectionKind::Dereference, left_form);
                let right_value = right.project(MirProjectionKind::Dereference, right_form);

                let parts = [
                    left_value.project(MirProjectionKind::Dereference, *left_part),
                    right_value.project(MirProjectionKind::Dereference, *right_part),
                ];

                let (block, value) = self.call_part(entry, self.part(), parts)?;

                self.ret(block, value);

                Ok(())
            }
            (TypeData::OwnedIndirection { .. }, TypeData::OwnedIndirection { .. }) => {
                let ComparedForm::Box(call) = form else {
                    panic!("a box comparison reaches the contents through the storage policy, not {form:?}");
                };

                let [left_value, right_value] = [(&left, left_form), (&right, right_form)].map(|(operand, form)| {
                    let owner = operand.project(MirProjectionKind::Dereference, form);

                    crate::lowering::reach_owned_target(
                        self.builder,
                        self.values,
                        entry,
                        &self.source,
                        &owner,
                        call,
                        None,
                    )
                    .map_err(SyntheticLoweringError::Capacity)
                });

                let (block, value) = self.call_part(entry, self.part(), [left_value?, right_value?])?;

                self.ret(block, value);

                Ok(())
            }
            (TypeData::Tuple(left_elements), TypeData::Tuple(right_elements)) => {
                assert!(
                    left_elements.len() == self.parts.len() && right_elements == left_elements,
                    "a tuple comparison has one part for each pair of elements"
                );

                let operands = [(left, left_form), (right, right_form)]
                    .map(|(operand, form)| operand.project(MirProjectionKind::Dereference, form));

                let block = self.compare_fields(entry, &operands, self.parts, MirProjectionKind::TupleField)?;

                self.decide(block, Decided::Equal)
            }
            (TypeData::Named { .. }, TypeData::Named { .. }) => {
                let operands = [(left, left_form), (right, right_form)]
                    .map(|(operand, form)| operand.project(MirProjectionKind::Dereference, form));

                match form {
                    ComparedForm::Union(variants) => self.lower_union(entry, &operands, &variants),
                    _ => {
                        let block = self.compare_fields(entry, &operands, self.parts, MirProjectionKind::TupleField)?;

                        self.decide(block, Decided::Equal)
                    }
                }
            }
            (TypeData::Nullable(left_part), TypeData::Nullable(right_part)) => {
                let parts = [
                    left.project(MirProjectionKind::Dereference, left_form)
                        .project(MirProjectionKind::NullableValue, *left_part),
                    right
                        .project(MirProjectionKind::Dereference, right_form)
                        .project(MirProjectionKind::NullableValue, *right_part),
                ];

                self.lower_nullable(entry, [left, right], parts)
            }
            (
                TypeData::Array { element: left_part, .. } | TypeData::Slice(left_part),
                TypeData::Array { element: right_part, .. } | TypeData::Slice(right_part),
            ) => self.lower_sequence(entry, [left, right], [*left_part, *right_part]),
            (left, right) => panic!("a type form comparison compares two type forms, not {left:?} and {right:?}"),
        }
    }

    /// An absent value comes before every present value, and two present values compare by their contents.
    pub(super) fn lower_nullable(
        &mut self,
        entry: MirBlockId,
        operands: [MirPlace; 2],
        parts: [MirPlace; 2],
    ) -> Result<(), SyntheticLoweringError> {
        let [left, right] = operands.map(|operand| {
            let ty = operand.ty();
            let nullable = self.borrowed(ty);

            MirOperationKind::NullableQuery(MirNullableQuery::new(
                MirNullableQueryKind::IsPresent,
                MirOperand::Copy(operand),
                ty,
                nullable,
                self.boolean,
            ))
        });

        let left = self.value(entry, left, self.boolean)?;
        let right = self.value(entry, right, self.boolean)?;
        let right = self.store(entry, right, self.boolean)?;

        let [left_present, left_absent] = self.branch(entry, left)?;

        let [both_present, only_left] = self.branch(left_present, MirOperand::Copy(right.clone()))?;

        let [only_right, both_absent] = self.branch(left_absent, MirOperand::Copy(right))?;

        let equal = self.compare_pair(both_present, self.part(), parts)?;

        self.decide(equal, Decided::Equal)?;
        self.decide(only_left, Decided::Greater)?;
        self.decide(only_right, Decided::Less)?;

        self.decide(both_absent, Decided::Equal)
    }

    /// Compares the elements by position. When every pair the sequences share is equal, the shorter sequence comes
    /// first.
    pub(super) fn lower_sequence(
        &mut self,
        entry: MirBlockId,
        operands: [MirPlace; 2],
        elements: [TypeId; 2],
    ) -> Result<(), SyntheticLoweringError> {
        let [left_length, right_length] = operands.clone().map(|operand| {
            let ty = operand.ty();

            MirOperationKind::Memory(Box::new(MirMemoryOperation::new(
                CheckedMemoryOperationKind::SequenceLength,
                [MirOperand::Copy(operand)],
                [ty],
                Some(self.length),
            )))
        });

        let left_length = self.value(entry, left_length, self.length)?;
        let left_length = self.store(entry, left_length, self.length)?;
        let right_length = self.value(entry, right_length, self.length)?;
        let right_length = self.store(entry, right_length, self.length)?;

        // Sequences of different lengths are unequal, so `equals` compares no element of them.
        let entry = if self.ordering.is_none() {
            let same = self.value(
                entry,
                MirOperationKind::Binary {
                    operator: MirBinaryOperator::Equal,
                    left: MirOperand::Copy(left_length.clone()),
                    right: MirOperand::Copy(right_length.clone()),
                },
                self.boolean,
            )?;

            let [same, different] = self.branch(entry, same)?;

            self.decide(different, Decided::Less)?;

            same
        } else {
            entry
        };

        let zero = self.integer(0)?;
        let one = self.integer(1)?;

        let header = self.block()?;

        let index = self
            .builder
            .push_block_parameter(header, self.source.clone(), self.length)
            .map_err(SyntheticLoweringError::Capacity)?;

        let index = self.store(header, MirOperand::Value(index), self.length)?;

        self.builder.set_terminator(
            entry,
            self.source.clone(),
            MirTerminatorKind::Goto(MirEdge::new(header, [zero])),
        );

        let within_left = self.less(header, MirOperand::Copy(index.clone()), MirOperand::Copy(left_length.clone()))?;

        let [left_element, done] = self.branch(header, within_left)?;

        let within_right = self.less(
            left_element,
            MirOperand::Copy(index.clone()),
            MirOperand::Copy(right_length.clone()),
        )?;

        let body = self.block()?;

        self.builder.set_terminator(
            left_element,
            self.source.clone(),
            MirTerminatorKind::Branch {
                condition: within_right,
                then_edge: MirEdge::new(body, []),
                else_edge: MirEdge::new(done, []),
            },
        );

        let parts = [0, 1].map(|side| {
            let operand: &MirPlace = &operands[side];
            let sequence = self.borrowed(operand.ty());

            operand
                .project(MirProjectionKind::Dereference, sequence)
                .project(MirProjectionKind::Index(MirOperand::Copy(index.clone())), elements[side])
        });

        let next = self.compare_pair(body, self.part(), parts)?;

        let following = self.value(
            next,
            MirOperationKind::Binary {
                operator: MirBinaryOperator::Add,
                left: MirOperand::Copy(index),
                right: one,
            },
            self.length,
        )?;

        self.builder.set_terminator(
            next,
            self.source.clone(),
            MirTerminatorKind::Goto(MirEdge::new(header, [following])),
        );

        // Every shared pair is equal, so the lengths decide.
        let shorter = self.less(
            done,
            MirOperand::Copy(left_length.clone()),
            MirOperand::Copy(right_length.clone()),
        )?;

        let [shorter, not_shorter] = self.branch(done, shorter)?;

        let longer = self.less(not_shorter, MirOperand::Copy(right_length), MirOperand::Copy(left_length))?;

        let [longer, same] = self.branch(not_shorter, longer)?;

        self.decide(shorter, Decided::Less)?;
        self.decide(longer, Decided::Greater)?;

        self.decide(same, Decided::Equal)
    }

    /// Two values with the same variant compare by its payload, and otherwise the variant that is declared first comes
    /// first.
    pub(super) fn lower_union(
        &mut self,
        entry: MirBlockId,
        operands: &[MirPlace; 2],
        variants: &[(UnionVariantSymbolId, usize)],
    ) -> Result<(), SyntheticLoweringError> {
        // A union without variants has no values.
        let Some(((last, _), earlier)) = variants.split_last() else {
            self.builder
                .set_terminator(entry, self.source.clone(), MirTerminatorKind::Unreachable);

            return Ok(());
        };

        let mut block = entry;

        if !earlier.is_empty() {
            let (named, left) = self.variant_position(block, &operands[0], variants)?;

            let (named, right) = self.variant_position(named, &operands[1], variants)?;

            block = self.compare_numbers(named, [left, right].map(MirOperand::Copy))?;
        }

        // Both operands have the same variant now.
        let all_have_payloads = variants.iter().all(|(_, count)| *count > 0);
        let mut parts = self.parts;

        for (variant, count) in variants.iter().copied() {
            let (payload, rest) = parts.split_at(count);

            parts = rest;

            if payload.is_empty() {
                continue;
            }

            let same = if variant == *last && all_have_payloads {
                block
            } else {
                let [same, other] = self.branch_on_variant(block, &operands[0], variant)?;

                block = other;

                same
            };

            let equal = self.compare_fields(same, operands, payload, |ordinal| {
                MirProjectionKind::ActiveUnionPayloadElement { variant, ordinal: SymbolOrdinal::new(ordinal) }
            })?;

            self.decide(equal, Decided::Equal)?;

            if same == block {
                return Ok(());
            }
        }

        self.decide(block, Decided::Equal)
    }

    /// Returns the block that knows the position of a union's variant among all `variants`, and that position.
    pub(super) fn variant_position(
        &mut self,
        entry: MirBlockId,
        operand: &MirPlace,
        variants: &[(UnionVariantSymbolId, usize)],
    ) -> Result<(MirBlockId, MirPlace), SyntheticLoweringError> {
        let known = self.block()?;

        let position = self
            .builder
            .push_block_parameter(known, self.source.clone(), self.length)
            .map_err(SyntheticLoweringError::Capacity)?;

        let mut block = entry;

        for (index, (variant, _)) in (0..).zip(variants) {
            let mut matched = block;

            // Every other variant is ruled out for the last one.
            if Some(variant) != variants.last().map(|(last, _)| last) {
                let [holds, other] = self.branch_on_variant(block, operand, *variant)?;

                matched = holds;
                block = other;
            }

            let index = self.integer(index)?;

            self.builder.set_terminator(
                matched,
                self.source.clone(),
                MirTerminatorKind::Goto(MirEdge::new(known, [index])),
            );
        }

        let position = self.store(known, MirOperand::Value(position), self.length)?;

        Ok((known, position))
    }

    /// Ends `block` with a branch on whether a union has a variant, and returns the blocks for yes and no.
    pub(super) fn branch_on_variant(
        &mut self,
        block: MirBlockId,
        operand: &MirPlace,
        variant: UnionVariantSymbolId,
    ) -> Result<[MirBlockId; 2], SyntheticLoweringError> {
        let matched = self.block()?;
        let unmatched = self.block()?;

        self.builder.set_terminator(
            block,
            self.source.clone(),
            MirTerminatorKind::PatternBranch {
                subject: MirOperand::Copy(operand.clone()),
                predicate: MirPatternPredicate::ActiveUnionVariant(variant),
                matched: MirEdge::new(matched, []),
                unmatched: MirEdge::new(unmatched, []),
            },
        );

        Ok([matched, unmatched])
    }

    /// The one part of a type form that isn't made of several.
    pub(super) fn part(&self) -> TypeFormPart {
        let [part] = self.parts else {
            panic!("this type form has one part, not {:?}", self.parts);
        };

        *part
    }
}
