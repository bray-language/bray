use std::num::NonZeroU16;

use bray_compiler_known::RepresentationRole;
use bray_ir::{
    MirBinaryOperator, MirBlockId, MirBlockKind, MirEdge, MirNumericConversionKind, MirOperand, MirOperationKind,
    MirSourceAnchor, MirTerminatorKind, MirUnitBuilder,
};
use bray_symbols::{
    AvailableCompilerKnownSymbols, ConstantValueData, ConstantValueKind, IntegerConstant, NamedTypeSymbolId,
    RealConstantBits, SemanticValueStore, StructSymbolId, TypeData, TypeId,
};

use crate::SyntheticLoweringError;

/// Adds the blocks and the scalar operations of a compiler-provided body.
pub(super) struct ScalarBody<'build> {
    pub(super) builder: &'build mut MirUnitBuilder,
    pub(super) values: &'build SemanticValueStore,
    pub(super) symbols: &'build AvailableCompilerKnownSymbols,
    pub(super) source: MirSourceAnchor,
}

impl ScalarBody<'_> {
    pub(super) fn boolean(&self) -> Result<TypeId, SyntheticLoweringError> {
        let symbol = self
            .symbols
            .representation_symbol::<StructSymbolId>(RepresentationRole::ScalarBool)
            .expect("a scalar body has the bool representation");

        self.values
            .intern_non_generic_named_type(NamedTypeSymbolId::Struct(symbol))
            .map_err(SyntheticLoweringError::SemanticValue)
    }

    pub(super) fn integer(&self, ty: TypeId, value: &IntegerConstant) -> Result<MirOperand, SyntheticLoweringError> {
        let value = self
            .values
            .intern_constant_value(ConstantValueData::new(ty, ConstantValueKind::Integer(value.clone())))
            .map_err(SyntheticLoweringError::SemanticValue)?;

        Ok(MirOperand::Constant { value, ty })
    }

    pub(super) fn real(&self, ty: TypeId, value: RealConstantBits) -> Result<MirOperand, SyntheticLoweringError> {
        let value = self
            .values
            .intern_constant_value(ConstantValueData::new(ty, ConstantValueKind::Real(value)))
            .map_err(SyntheticLoweringError::SemanticValue)?;

        Ok(MirOperand::Constant { value, ty })
    }

    pub(super) fn block(&mut self) -> Result<MirBlockId, SyntheticLoweringError> {
        self.builder
            .push_block(self.source.clone(), MirBlockKind::Ordinary)
            .map_err(SyntheticLoweringError::Capacity)
    }

    pub(super) fn binary(
        &mut self,
        block: MirBlockId,
        operator: MirBinaryOperator,
        left: MirOperand,
        right: MirOperand,
        ty: TypeId,
    ) -> Result<MirOperand, SyntheticLoweringError> {
        self.push(block, MirOperationKind::Binary { operator, left, right }, ty)
    }

    pub(super) fn push(
        &mut self,
        block: MirBlockId,
        operation: MirOperationKind,
        ty: TypeId,
    ) -> Result<MirOperand, SyntheticLoweringError> {
        let commit = self
            .builder
            .push_operation(block, self.source.clone(), operation, Some(ty))
            .map_err(SyntheticLoweringError::Capacity)?;

        Ok(MirOperand::Value(
            commit.result().expect("scalar operation produces its typed value"),
        ))
    }

    pub(super) fn ret(&mut self, block: MirBlockId, value: MirOperand) {
        self.builder
            .set_terminator(block, self.source.clone(), MirTerminatorKind::Return { value: Some(value) });
    }

    pub(super) fn branch(&mut self, block: MirBlockId, condition: MirOperand, holds: MirBlockId, fails: MirBlockId) {
        self.builder.set_terminator(
            block,
            self.source.clone(),
            MirTerminatorKind::Branch {
                condition,
                then_edge: MirEdge::new(holds, []),
                else_edge: MirEdge::new(fails, []),
            },
        );
    }

    /// Returns the integer type of a bit count, which source code may have no name for.
    pub(super) fn exact_integer(&self, bits: u16, signed: bool) -> Result<TypeId, SyntheticLoweringError> {
        self.values
            .intern_type(TypeData::ExactInteger {
                bits: NonZeroU16::new(bits).expect("an integer type has bits"),
                signed,
            })
            .map_err(SyntheticLoweringError::SemanticValue)
    }
}

/// Converts an integer to another integer type of any width, keeping its low bits, or a real number that fits toward
/// zero.
pub(super) const fn truncate(operand: MirOperand) -> MirOperationKind {
    MirOperationKind::NumericConversion {
        kind: MirNumericConversionKind::Truncate,
        operand,
        contract: None,
    }
}
