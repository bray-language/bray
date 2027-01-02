use std::hash::Hash;
use std::sync::Arc;

use bray_base::{NonEmptySharedStr, StableDigestHasher};
use bray_declarations::SyntaxAnchor;

use bray_bound_tree::BoundUnitKey;
use bray_ir::{MirBlockKind, MirOperationKind, MirSourceAnchor, MirStorageKind, MirUnit, MirUnitKind, MirValueOrigin};
use bray_source::DocumentPosition;
use bray_symbols::{
    AnySymbolId, ConstantTermId, ConstantValueId, GenericSubstitutionId, ImplementationInstanceId,
    ImplementationRequirementKey, TraitApplicationId, TypeId,
};

#[cfg(test)]
use bray_ir::MirProjectionKind;
#[cfg(test)]
use bray_symbols::CallablePhaseBehaviors;

use crate::{
    InterfaceConstantTermId, InterfaceConstantValueId, InterfaceGenericSubstitutionId,
    InterfaceImplementationInstanceId, InterfaceSymbolReference, InterfaceTraitApplicationId, InterfaceTypeId,
};
use bray_base::WireEncoder;

use super::super::super::codec::write_string;
use super::super::support::{ExecutableTemplateReferences, FORMAT_VERSION, TemplateTable, write_count, write_optional};

/// Maps compilation-local semantic identities into one package interface's tables.
pub trait ExecutableTemplateEncodeContext {
    /// Error reported while completing a required interface semantic record.
    type Error;

    /// Maps one semantic type.
    fn type_id(&mut self, id: TypeId) -> Result<InterfaceTypeId, Self::Error>;

    /// Maps one canonical constant value.
    fn constant_value_id(&mut self, id: ConstantValueId) -> Result<InterfaceConstantValueId, Self::Error>;

    /// Maps one open or closed constant term.
    fn constant_term_id(&mut self, id: ConstantTermId) -> Result<InterfaceConstantTermId, Self::Error>;

    /// Maps one generic substitution.
    fn substitution_id(&mut self, id: GenericSubstitutionId) -> Result<InterfaceGenericSubstitutionId, Self::Error>;

    /// Maps one applied trait.
    fn trait_application_id(&mut self, id: TraitApplicationId) -> Result<InterfaceTraitApplicationId, Self::Error>;

    /// Returns a requirement that the template relies on, with what satisfies it here.
    fn stated_requirement(
        &self,
        requirement: ImplementationRequirementKey,
    ) -> Result<ImplementationRequirementKey, Self::Error>;

    /// Returns the arguments of a trait's member for a call through `requirement`, with what satisfies the constraints of
    /// the member here.
    fn stated_member_use(
        &self,
        member: GenericSubstitutionId,
        requirement: ImplementationRequirementKey,
    ) -> Result<GenericSubstitutionId, Self::Error>;

    /// Maps one selected implementation instance.
    fn implementation_instance_id(
        &mut self,
        id: ImplementationInstanceId,
    ) -> Result<InterfaceImplementationInstanceId, Self::Error>;

    /// Maps one declaration identity.
    fn symbol_reference(&mut self, id: AnySymbolId) -> Result<InterfaceSymbolReference, Self::Error>;

    /// Maps one source-owned nested executable unit into its artifact-local identity.
    fn nested_executable_id(&mut self, key: &BoundUnitKey) -> Result<bray_ir::MirExecutableTemplateId, Self::Error>;

    /// Returns the text of one source anchor and the version of its source.
    fn source_position(&self, source: SyntaxAnchor) -> DocumentPosition;
}

/// Failure while encoding one checked executable template.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ExecutableTemplateEncodeError<E> {
    /// Completing one referenced semantic record failed.
    Semantic(E),
    /// Compiler-generated product-host MIR cannot be exported as a callable template.
    InvalidUnitKind,
}

/// Encodes one checked generic MIR unit using package-interface semantic references.
pub fn encode_executable_template<C: ExecutableTemplateEncodeContext>(
    unit: &MirUnit,
    context: &mut C,
) -> Result<Arc<[u8]>, ExecutableTemplateEncodeError<C::Error>> {
    encode_unit(unit, context, EncodingPurpose::InterfaceTemplate)
}

/// Encodes complete MIR structure using caller-supplied semantic reference identities.
pub fn encode_codegen_mir<C: ExecutableTemplateEncodeContext>(
    unit: &MirUnit,
    context: &mut C,
) -> Result<Arc<[u8]>, ExecutableTemplateEncodeError<C::Error>> {
    encode_unit(unit, context, EncodingPurpose::CodegenContent)
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum EncodingPurpose {
    InterfaceTemplate,
    CodegenContent,
}

fn encode_unit<C: ExecutableTemplateEncodeContext>(
    unit: &MirUnit,
    context: &mut C,
    purpose: EncodingPurpose,
) -> Result<Arc<[u8]>, ExecutableTemplateEncodeError<C::Error>> {
    if purpose == EncodingPurpose::InterfaceTemplate
        && matches!(unit.source(), bray_ir::MirSourceOrigin::GeneratedHelper(_))
    {
        return Err(ExecutableTemplateEncodeError::InvalidUnitKind);
    }

    let mut encoder = Encoder {
        wire: WireEncoder::new(),
        context,
        purpose,
        references: Default::default(),
    };

    encoder.target(unit.target());
    encoder.unit_kind(unit.kind())?;
    encoder.wire.write_number(unit.entry().slot());

    write_count(&mut encoder.wire, unit.blocks().len());

    for block in unit.blocks() {
        encoder.block_kind(block.kind());
        write_count(&mut encoder.wire, block.parameters().len());

        for parameter in block.parameters() {
            encoder.wire.write_number(parameter.slot());
        }

        write_count(&mut encoder.wire, block.operations().len());

        for operation in block.operations() {
            encoder.wire.write_number(operation.slot());
        }
    }

    write_count(&mut encoder.wire, unit.storages().len());

    for storage in unit.storages() {
        encoder.storage_kind(storage.kind())?;
        encoder.ty(storage.ty())?;
    }

    write_count(&mut encoder.wire, unit.values().len());

    for value in unit.values() {
        encoder.ty(value.ty())?;

        match value.origin() {
            MirValueOrigin::BlockParameter(block) => {
                encoder.wire.write_number(0);
                encoder.wire.write_number(block.slot());
            }
            MirValueOrigin::Operation(operation) => {
                encoder.wire.write_number(1);
                encoder.wire.write_number(operation.slot());
            }
        }
    }

    let document = encoder.report_document(unit);

    write_optional(&mut encoder.wire, document.as_ref(), |wire, document| {
        write_string(wire, document.as_str());
    });

    write_count(&mut encoder.wire, unit.operations().len());

    for operation in unit.operations() {
        write_optional(&mut encoder.wire, operation.result(), |wire, result| {
            wire.write_number(result.slot());
        });

        encoder.operation(operation.kind())?;

        if document.is_some() && matches!(operation.kind(), MirOperationKind::PanicReport(_)) {
            let position = encoder
                .source_position(operation.source())
                .expect("all reports of a source body have a position")
                .position();

            encoder.wire.write_number(position.line());
            encoder.wire.write_number(position.column());
        }
    }

    for block in unit.blocks() {
        encoder.terminator(block.terminator().kind())?;
    }

    encoder.frame_descriptor(unit)?;
    encoder.cleanup_continuation(unit);

    write_count(&mut encoder.wire, unit.entry_checks().len());

    for block in unit.entry_checks() {
        encoder.wire.write_number(block.slot());
    }

    // Codegen content is only hashed, so it needs no reference header.
    if purpose == EncodingPurpose::CodegenContent {
        return Ok(Arc::from(encoder.wire.into_bytes()));
    }

    // The reference header lets a consumer decode only the interface values that the body uses.
    let mut wire = WireEncoder::new();

    wire.write_number(FORMAT_VERSION);

    ExecutableTemplateReferences {
        tables: encoder.references.map(|table| table.into_iter().collect()),
    }
    .write(&mut wire);

    wire.write_bytes(encoder.wire.bytes());

    Ok(Arc::from(wire.into_bytes()))
}

#[cfg(test)]
pub(in crate::implementation::executable) fn encode_projection_for_test<C: ExecutableTemplateEncodeContext>(
    projection: &MirProjectionKind,
    context: &mut C,
) -> Result<Vec<u8>, ExecutableTemplateEncodeError<C::Error>> {
    encode_for_test(context, |encoder| encoder.projection_kind(projection))
}

#[cfg(test)]
pub(in crate::implementation::executable) fn encode_phases_for_test<C: ExecutableTemplateEncodeContext>(
    phases: &CallablePhaseBehaviors,
    context: &mut C,
) -> Result<Vec<u8>, ExecutableTemplateEncodeError<C::Error>> {
    encode_for_test(context, |encoder| encoder.phase_behaviors(Some(phases)))
}

#[cfg(test)]
fn encode_for_test<C: ExecutableTemplateEncodeContext>(
    context: &mut C,
    encode: impl FnOnce(&mut Encoder<'_, C>) -> Result<(), ExecutableTemplateEncodeError<C::Error>>,
) -> Result<Vec<u8>, ExecutableTemplateEncodeError<C::Error>> {
    let mut encoder = Encoder {
        wire: WireEncoder::new(),
        context,
        purpose: EncodingPurpose::InterfaceTemplate,
        references: Default::default(),
    };

    encode(&mut encoder)?;

    Ok(encoder.wire.into_bytes())
}

pub(super) struct Encoder<'context, C> {
    pub(super) wire: WireEncoder,
    pub(super) context: &'context mut C,
    pub(super) purpose: EncodingPurpose,
    pub(super) references: [std::collections::BTreeSet<u32>; TemplateTable::COUNT],
}

impl<C: ExecutableTemplateEncodeContext> Encoder<'_, C> {
    /// Returns the source file that the panic reports of an interface template name.
    ///
    /// A body lies in one file. The mappings of a code generation unit hold the positions of its reports.
    fn report_document(&self, unit: &MirUnit) -> Option<NonEmptySharedStr> {
        if self.purpose == EncodingPurpose::CodegenContent {
            return None;
        }

        // The clone shares the name of the file.
        unit.operations()
            .iter()
            .find(|operation| matches!(operation.kind(), MirOperationKind::PanicReport(_)))
            .and_then(|operation| self.source_position(operation.source()))
            .map(|position| position.document().clone())
    }

    fn source_position(&self, source: &MirSourceAnchor) -> Option<DocumentPosition> {
        match source {
            MirSourceAnchor::Source(origin) => Some(self.context.source_position(origin.source_anchor())),
            // The clone shares the name of the file.
            MirSourceAnchor::ImportedSource { position, .. } => Some(position.clone()),
            MirSourceAnchor::CompilerProvidedCallable(_)
            | MirSourceAnchor::ExecutableHost(_)
            | MirSourceAnchor::GeneratedHelper(_)
            | MirSourceAnchor::ImportedExecutable(_) => None,
        }
    }

    fn target(&mut self, target: &bray_ir::MirTargetContract) {
        self.wire.write_bytes(&target.compatibility_digest());
    }

    fn unit_kind(&mut self, kind: &MirUnitKind) -> Result<(), ExecutableTemplateEncodeError<C::Error>> {
        match kind {
            MirUnitKind::Synchronous => self.wire.write_number(0),
            MirUnitKind::ProtectedAsyncFrame(frame) => {
                self.wire.write_number(1);
                self.wire.write_bytes(&frame.digest());
            }
            MirUnitKind::ExecutableHost(_) if self.purpose == EncodingPurpose::CodegenContent => {
                self.wire.write_number(2);
            }
            MirUnitKind::ExecutableHost(_) => {
                return Err(ExecutableTemplateEncodeError::InvalidUnitKind);
            }
        }

        Ok(())
    }

    fn block_kind(&mut self, kind: MirBlockKind) {
        self.wire.write_number(match kind {
            MirBlockKind::Ordinary => 0,
            MirBlockKind::CleanupBroadcast => 1,
            MirBlockKind::LifecycleResolution => 2,
        });
    }

    fn storage_kind(&mut self, kind: &MirStorageKind) -> Result<(), ExecutableTemplateEncodeError<C::Error>> {
        let (tag, ordinal) = match kind {
            MirStorageKind::Parameter(ordinal) => (0, Some(*ordinal)),
            MirStorageKind::BorrowedParameter(ordinal) => (10, Some(*ordinal)),
            MirStorageKind::Local => (1, None),
            MirStorageKind::Temporary => (2, None),
            MirStorageKind::FrameCompletion => (11, None),
            MirStorageKind::CleanupReport => (12, None),
            MirStorageKind::Return => (3, None),
            MirStorageKind::InactiveFrame => (4, None),
            MirStorageKind::CurrentFrame => (5, None),
            MirStorageKind::CurrentTask => (6, None),
            MirStorageKind::ChildTask => (7, None),
            MirStorageKind::Static(_) => (8, None),
            MirStorageKind::NativeStatic(_) => (9, None),
        };

        self.wire.write_number(tag);

        if let Some(ordinal) = ordinal {
            self.wire.write_number(ordinal);
        }

        if let MirStorageKind::Static(reference) | MirStorageKind::NativeStatic(reference) = kind {
            self.symbol(reference.template().declaration().into())?;
            self.substitution(reference.substitution())?;

            if self.purpose == EncodingPurpose::CodegenContent {
                let mut target_identity = StableDigestHasher::new();

                reference.target().hash(&mut target_identity);

                self.wire.write_bytes(&target_identity.finalize());
            }
        }

        Ok(())
    }
}
