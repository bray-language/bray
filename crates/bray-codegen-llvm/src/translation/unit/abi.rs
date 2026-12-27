use bray_codegen::{CodegenAggregateCoercion, CodegenFailure};
use bray_symbols::TypeId;
use inkwell::values::{BasicValue, BasicValueEnum, PointerValue};

use super::core::UnitTranslator;
use super::support::{extract_value, insert_value, llvm};
use crate::translation::clear_storage;

impl<'context, 'module, 'request, 'types> UnitTranslator<'context, 'module, 'request, 'types> {
    pub(super) fn encode_abi_pieces(
        &mut self,
        value: BasicValueEnum<'context>,
        ty: TypeId,
        coercion: &CodegenAggregateCoercion,
    ) -> Result<Vec<BasicValueEnum<'context>>, CodegenFailure> {
        let storage = if self.types.is_address_value(ty)? && !self.registers_exceed_value(ty, coercion)? {
            super::support::pointer_value(value).expect("ABI aggregate has its storage carrier")
        } else {
            let storage = self.allocate_abi_storage(ty, coercion)?;

            self.store_value(storage, value, ty)?;

            storage
        };

        coercion
            .pieces()
            .iter()
            .map(|piece| {
                let pointer = self.representation_offset_pointer(storage, piece.offset_bytes)?;
                let ty = self.types.abi_scalar_type(piece.scalar)?;
                let value = llvm(self.builder.build_load(ty, pointer, "abi.piece"))?;

                value
                    .as_instruction_value()
                    .expect("ABI piece load is an instruction")
                    .set_alignment(1)
                    .unwrap_or_else(|report| panic!("an ABI piece load accepts byte alignment: {report}"));

                Ok(value)
            })
            .collect()
    }

    pub(super) fn decode_abi_pieces(
        &mut self,
        ty: TypeId,
        coercion: &CodegenAggregateCoercion,
        pieces: &[BasicValueEnum<'context>],
    ) -> Result<BasicValueEnum<'context>, CodegenFailure> {
        let mapped = self.types.map(ty)?;
        let storage = self.allocate_temporary(mapped, "abi.value")?;

        self.store_abi_pieces(storage, ty, coercion, pieces)?;

        self.place_value(storage, ty, "abi.semantic.value")
    }

    /// Stores a value that arrives in registers.
    pub(super) fn store_abi_pieces(
        &mut self,
        destination: PointerValue<'context>,
        ty: TypeId,
        coercion: &CodegenAggregateCoercion,
        pieces: &[BasicValueEnum<'context>],
    ) -> Result<(), CodegenFailure> {
        assert_eq!(coercion.pieces().len(), pieces.len(), "ABI register pieces match their mapping");

        let storage = if self.registers_exceed_value(ty, coercion)? {
            self.allocate_abi_storage(ty, coercion)?
        } else {
            destination
        };

        let mapped = self.types.map(ty)?;

        if self.register_bytes(coercion)? < self.types.target_data().get_store_size(&mapped) {
            clear_storage(&self.builder, self.types, storage, mapped)?;
        }

        for (piece, value) in coercion.pieces().iter().zip(pieces) {
            let pointer = self.representation_offset_pointer(storage, piece.offset_bytes)?;

            llvm(self.builder.build_store(pointer, *value))?
                .set_alignment(1)
                .unwrap_or_else(|report| panic!("an ABI piece store accepts byte alignment: {report}"));
        }

        if storage != destination {
            let value = self.place_value(storage, ty, "abi.register.part")?;

            self.store_value(destination, value, ty)?;
        }

        Ok(())
    }

    /// Allocates storage for a value that also holds its registers, which can be larger than the value.
    fn allocate_abi_storage(
        &mut self,
        ty: TypeId,
        coercion: &CodegenAggregateCoercion,
    ) -> Result<PointerValue<'context>, CodegenFailure> {
        let storage = match coercion.pieces() {
            [piece] if self.registers_exceed_value(ty, coercion)? => self.types.abi_scalar_type(piece.scalar)?,
            _ => self.types.map(ty)?,
        };

        self.allocate_temporary(storage, "abi.value")
    }

    /// Whether only the first bytes of the register belong to the value, as for a small structure on ARM.
    fn registers_exceed_value(
        &mut self,
        ty: TypeId,
        coercion: &CodegenAggregateCoercion,
    ) -> Result<bool, CodegenFailure> {
        let mapped = self.types.map(ty)?;
        let exceed = self.register_bytes(coercion)? > self.types.target_data().get_store_size(&mapped);

        assert!(
            !exceed || coercion.pieces().len() == 1,
            "several registers never hold more than their value: {coercion:?}"
        );

        Ok(exceed)
    }

    fn register_bytes(&self, coercion: &CodegenAggregateCoercion) -> Result<u64, CodegenFailure> {
        coercion
            .pieces()
            .iter()
            .map(|piece| {
                let register = self.types.abi_scalar_type(piece.scalar)?;

                Ok(self.types.target_data().get_store_size(&register))
            })
            .sum()
    }

    pub(super) fn encode_abi_result(
        &mut self,
        value: BasicValueEnum<'context>,
        ty: TypeId,
        coercion: &CodegenAggregateCoercion,
    ) -> Result<BasicValueEnum<'context>, CodegenFailure> {
        let pieces = self.encode_abi_pieces(value, ty, coercion)?;

        if pieces.len() == 1 {
            return Ok(pieces[0]);
        }

        let mut result = self.types.coercion_result_type(coercion)?.const_zero();

        for (index, piece) in pieces.into_iter().enumerate() {
            result = insert_value(&self.builder, result, piece, index)?;
        }

        Ok(result)
    }

    pub(super) fn decode_abi_result(
        &mut self,
        value: BasicValueEnum<'context>,
        ty: TypeId,
        coercion: &CodegenAggregateCoercion,
    ) -> Result<BasicValueEnum<'context>, CodegenFailure> {
        let pieces = if coercion.pieces().len() == 1 {
            vec![value]
        } else {
            (0..coercion.pieces().len())
                .map(|index| {
                    extract_value(
                        &self.builder,
                        value,
                        crate::conversion::resource_limit(
                            index,
                            bray_diagnostics::DiagnosticCodegenResource::AbiResultPiece,
                        )?,
                    )
                })
                .collect::<Result<Vec<_>, _>>()?
        };

        self.decode_abi_pieces(ty, coercion, &pieces)
    }
}
