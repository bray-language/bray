use bray_codegen::{CodegenFailure, CodegenParameterMapping, CodegenResultMapping, CodegenTypeBehavior};
use bray_ir::{MirStorageId, MirStorageKind};
use bray_symbols::TypeId;
use inkwell::module::Linkage;
use inkwell::values::PointerValue;
use std::collections::{BTreeMap, BTreeSet};

use super::core::UnitTranslator;
use super::forwarding::{JoinedStorages, joined_storages};
use super::packed::PlacePointer;
use super::support::{llvm, pointer_value};
use crate::translation::frame::{FRAME_COMPLETION_FIELD, FrameLayout};

impl<'context> UnitTranslator<'context, '_, '_, '_> {
    pub(super) fn initialize_native_static_storage(
        &mut self,
        storage: MirStorageId,
        destination: PointerValue<'context>,
    ) -> Result<(), CodegenFailure> {
        let mapping = self
            .request
            .mappings()
            .native_static_storage(self.instance.key(), storage)
            .expect("checked MIR translation requires an established mapping or value");

        let global = match mapping.direction() {
            bray_symbols::ForeignCallableDirection::Import => {
                let pointee = self.types.map(mapping.pointee_type())?;

                let global = self
                    .module
                    .get_global(mapping.symbol().as_str())
                    .unwrap_or_else(|| self.module.add_global(pointee, None, mapping.symbol().as_str()));

                let optional = mapping.presence() == bray_symbols::NativeSymbolPresence::Optional;

                global.set_linkage(if optional {
                    Linkage::ExternalWeak
                } else {
                    Linkage::External
                });

                if mapping.duration() == bray_symbols::StaticStorageDuration::ExactThread {
                    global.set_thread_local(true);
                }

                global
            }
            bray_symbols::ForeignCallableDirection::Export => self
                .module
                .get_global(mapping.symbol().as_str())
                .expect("checked MIR translation requires an established mapping or value"),
        };

        llvm(self.builder.build_store(destination, global.as_pointer_value()))?;

        Ok(())
    }

    pub(super) fn static_storage_pointer(
        &mut self,
        storage: MirStorageId,
    ) -> Result<PointerValue<'context>, CodegenFailure> {
        let mapping = self
            .request
            .mappings()
            .static_storage(self.instance.key(), storage)
            .expect("checked MIR translation requires an established mapping or value");

        let Some(accessor) = mapping.accessor_name() else {
            let storage = self
                .module
                .get_global(mapping.symbol().as_str())
                .expect("checked MIR translation requires an established mapping or value");

            return Ok(storage.as_pointer_value());
        };

        let accessor = self
            .module
            .get_function(&accessor)
            .expect("checked MIR translation requires an established mapping or value");

        let pointer = llvm(self.builder.build_call(accessor, &[], "static.access"))?
            .try_as_basic_value()
            .basic()
            .and_then(pointer_value)
            .expect("checked MIR translation requires an established mapping or value");

        Ok(pointer)
    }

    /// Creates the storages of the unit, except those that stay in a part of another storage. It returns these.
    pub(super) fn create_storages(&mut self) -> Result<JoinedStorages, CodegenFailure> {
        if let Some(layout) = self.frame_layout {
            self.create_frame_storages(layout)?;

            return Ok(JoinedStorages::default());
        }

        let joined = self.find_joined_storages()?;

        let entry = self.block(self.unit.entry());

        self.builder.position_at_end(entry);

        for (id, storage) in self.unit.storages_with_ids() {
            if joined.contains(id)
                || matches!(storage.kind(), MirStorageKind::Static(_) | MirStorageKind::BorrowedParameter(_))
            {
                continue;
            }

            // The function owns the storage that such a parameter arrives in, so it stays there.
            if let MirStorageKind::Parameter(position) = storage.kind()
                && matches!(
                    self.signature
                        .parameters()
                        .get(usize::try_from(*position).expect("a parameter position fits usize")),
                    Some(CodegenParameterMapping::Indirect { .. })
                )
            {
                continue;
            }

            let ty = self.types.map(storage.ty())?;

            // Resident reports and local outcome aliases rest in an outcome's report slot.
            let outcome = match (self.panic_report_context, &self.resident_report) {
                (Some(context), Some(resident)) if resident.storage() == id => Some(context),
                _ if self.local_outcome_aliases.contains(&id) => Some(self.local_call_outcome()?),
                _ => None,
            };

            let pointer = if let Some(outcome) = outcome {
                let outcome_type = crate::native::run_outcome_type(self.types.context(), self.request.target());

                llvm(
                    self.builder
                        .build_struct_gep(outcome_type, outcome, 2, &format!("storage.{}", id.slot())),
                )?
            } else if self.returned_results.contains_storage(id)
                && let Some(result) = self.returned_storage(storage.ty())?
            {
                result
            } else {
                llvm(self.builder.build_alloca(ty, &format!("storage.{}", id.slot())))?
            };

            self.storages.insert(id, pointer);

            if matches!(storage.kind(), MirStorageKind::NativeStatic(_)) {
                self.initialize_native_static_storage(id, pointer)?;
            }
        }

        Ok(joined)
    }

    /// Finds the large values that can stay where they are when another storage takes them.
    fn find_joined_storages(&mut self) -> Result<JoinedStorages, CodegenFailure> {
        let mut large = BTreeSet::new();

        for (id, storage) in self.unit.storages_with_ids() {
            let is_report = self
                .type_mapping(storage.ty())
                .is_some_and(|mapping| mapping.behavior() == Some(CodegenTypeBehavior::PanicReport));

            if !is_report && !self.returned_results.contains_storage(id) && self.types.is_address_value(storage.ty())? {
                large.insert(id);
            }
        }

        Ok(joined_storages(self.unit, &self.placed_values, |storage| {
            large.contains(&storage)
        }))
    }

    /// Locates the storages that stay in a part of another storage.
    pub(super) fn join_storages(&mut self, joined: &JoinedStorages) -> Result<(), CodegenFailure> {
        for (storage, part) in joined.iter() {
            let PlacePointer { pointer, packed } = self.located_place(part)?;

            // A storage has the alignment of its type, which a packed part can lack.
            let pointer = if packed {
                let ty = self.types.map(part.ty())?;

                self.allocate_temporary(ty, &format!("storage.{}", storage.slot()))?
            } else {
                pointer
            };

            self.storages.insert(storage, pointer);
        }

        Ok(())
    }

    /// Returns the part of the result storage where a returned storage with this type can rest.
    fn returned_storage(&mut self, ty: TypeId) -> Result<Option<PointerValue<'context>>, CodegenFailure> {
        if let Some(result) = self.result_storage(ty) {
            return Ok(Some(result));
        }

        let CodegenResultMapping::Indirect { pointee, .. } = *self.signature.result() else {
            return Ok(None);
        };

        // LLVM can keep an element without parts in a register, but only while it has a storage of its own.
        match self.result_storage(pointee) {
            Some(result) if self.types.is_address_value(ty)? => self.nullable_element_storage(result, pointee, ty),
            _ => Ok(None),
        }
    }

    /// Locates the storages that the frame keeps. `storage` allocates the others where this function first uses them.
    fn create_frame_storages(&mut self, layout: &FrameLayout<'context>) -> Result<(), CodegenFailure> {
        let dispatch = self
            .frame_dispatch
            .expect("checked MIR translation requires an established mapping or value");

        self.builder.position_at_end(dispatch);

        let pointer = self.frame_context_pointer()?;

        for (id, storage) in self.unit.storages_with_ids() {
            let field = match storage.kind() {
                MirStorageKind::FrameCompletion => Some(FRAME_COMPLETION_FIELD),
                _ => layout.field(id),
            };

            if let Some(field) = field {
                let storage = llvm(self.builder.build_struct_gep(
                    layout.context_type(),
                    pointer,
                    field,
                    &format!("storage.{}", id.slot()),
                ))?;

                self.storages.insert(id, storage);
            }

            if matches!(storage.kind(), MirStorageKind::NativeStatic(_)) {
                let destination = self.storage(id)?;

                self.initialize_native_static_storage(id, destination)?;
            }
        }

        Ok(())
    }

    pub(super) fn bind_parameters(&mut self) -> Result<(), CodegenFailure> {
        if self.frame_context().is_some() {
            return Ok(());
        }

        let mut llvm_index = usize::from(matches!(self.signature.result(), CodegenResultMapping::Indirect { .. }));

        let parameter_storages = self
            .unit
            .storages_with_ids()
            .filter_map(|(id, storage)| match storage.kind() {
                MirStorageKind::Parameter(position) | MirStorageKind::BorrowedParameter(position) => {
                    Some((position, id))
                }
                _ => None,
            })
            .collect::<BTreeMap<_, _>>();

        for (position, mapping) in self.signature.parameters().iter().enumerate() {
            let storage = u32::try_from(position)
                .ok()
                .and_then(|position| parameter_storages.get(&position).copied());

            match mapping {
                CodegenParameterMapping::Ignore => {}
                CodegenParameterMapping::Direct { ty, coercion, .. } => {
                    let count = mapping.machine_value_count();

                    if let Some(id) = storage {
                        let values = (llvm_index..llvm_index + count)
                            .map(|index| {
                                Ok(self
                                    .function
                                    .get_nth_param(crate::conversion::resource_limit(
                                        index,
                                        bray_diagnostics::DiagnosticCodegenResource::AbiParameterIndex,
                                    )?)
                                    .expect("ABI parameters match their classified signature"))
                            })
                            .collect::<Result<Vec<_>, CodegenFailure>>()?;

                        let borrowed = matches!(
                            self.unit.storage(id).map(bray_ir::MirStorage::kind),
                            Some(MirStorageKind::BorrowedParameter(_))
                        );

                        match (values.as_slice(), coercion) {
                            ([value], _) if borrowed => {
                                let pointer = pointer_value(*value).expect("a borrowed parameter is an address");

                                self.storages.insert(id, pointer);
                            }
                            (values, Some(coercion)) => {
                                let destination = self.storage(id)?;

                                self.store_abi_pieces(destination, *ty, coercion, values)?;
                            }
                            ([value], None) => {
                                let destination = self.storage(id)?;

                                llvm(self.builder.build_store(destination, *value))?;
                            }
                            _ => panic!("a parameter without register pieces is one value: {mapping:?}"),
                        }
                    }

                    llvm_index += count;
                }
                CodegenParameterMapping::Indirect { pointee, .. } => {
                    let source = self
                        .function
                        .get_nth_param(crate::conversion::resource_limit(
                            llvm_index,
                            bray_diagnostics::DiagnosticCodegenResource::AbiParameterIndex,
                        )?)
                        .and_then(pointer_value)
                        .expect("checked MIR translation requires an established mapping or value");

                    match storage.map(|storage| (storage, self.storages.get(&storage).copied())) {
                        Some((_, Some(destination))) => {
                            let value = self.place_value(source, *pointee, "parameter.indirect")?;

                            self.store_value(destination, value, *pointee)?;
                        }
                        Some((storage, None)) => {
                            self.storages.insert(storage, source);
                        }
                        None => {}
                    }

                    llvm_index += 1;
                }
            }
        }

        Ok(())
    }
}
