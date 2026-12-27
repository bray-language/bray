use bray_codegen::{CodegenAggregateCoercion, CodegenFailure};
use bray_symbols::TypeId;
use inkwell::types::BasicTypeEnum;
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
        let storage = if self.types.is_address_value(ty)? {
            super::support::pointer_value(value).expect("ABI aggregate has its storage carrier")
        } else {
            let storage = self.allocate_abi_storage(value.get_type(), coercion)?;

            llvm(self.builder.build_store(storage, value))?;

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

        let mapped = self.types.map(ty)?;
        let target = self.types.target_data();
        let size = target.get_store_size(&mapped);
        let written = pieces.iter().map(|piece| target.get_store_size(&piece.get_type())).sum::<u64>();

        // Only the first bytes of a register that is larger than the value belong to it.
        let storage = if written > size {
            self.allocate_abi_storage(mapped, coercion)?
        } else {
            destination
        };

        if written < size {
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

    /// Allocates storage for a value that also holds its register pieces, because a register can be larger than the value.
    fn allocate_abi_storage(
        &self,
        value: BasicTypeEnum<'context>,
        coercion: &CodegenAggregateCoercion,
    ) -> Result<PointerValue<'context>, CodegenFailure> {
        let mut storage = value;

        if let [piece] = coercion.pieces() {
            let piece = self.types.abi_scalar_type(piece.scalar)?;
            let target = self.types.target_data();

            if target.get_abi_size(&piece) > target.get_abi_size(&value) {
                storage = piece;
            }
        }

        self.allocate_temporary(storage, "abi.value")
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
