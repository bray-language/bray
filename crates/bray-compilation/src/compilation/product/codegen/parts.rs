//! Loops over the parts of a type in the body of an instance.

use bray_compiler_known::{CompilerKnownDeclarationKey, ImplementationHook};
use bray_ir::{MirPart, MirParts, MirPartsCase, MirProjectionKind, MirUnit};
use bray_symbols::{CallableDefinitionId, SymbolOrdinal, TraitCallableFulfillmentSymbolId};

use super::super::super::{CodegenPreparationError, Compilation};
use super::super::specialization::ConcreteCodegenInstance;
use crate::compilation::implementation::PartCopy;
use crate::fact::CancellationToken;

impl Compilation {
    /// Writes each loop over the parts of a type out, now that the type is known.
    pub(super) fn with_part_copies(
        &self,
        body: MirUnit,
        instance: &ConcreteCodegenInstance,
        cancellation: &CancellationToken,
    ) -> Result<MirUnit, CodegenPreparationError> {
        let symbols = self.available_compiler_known_symbols();

        let next = symbols
            .implementation_symbols::<TraitCallableFulfillmentSymbolId>(ImplementationHook::PartsNext)
            .next()
            .and_then(|symbol| CallableDefinitionId::try_new(symbol.into()))
            .expect("the catalog declares how a loop over parts goes on");

        let Some(cursor) = body.parts_cursor(next) else {
            return Ok(body);
        };

        let arguments = instance
            .substitution()
            .expect("a loop over parts belongs to an implementation with parameters");

        let (copies, diagnostics) = self.part_copies(cursor, arguments, cancellation)?.into_parts();

        if diagnostics.has_errors() {
            return Err(CodegenPreparationError::Diagnostics(diagnostics));
        }

        let key = CompilerKnownDeclarationKey::try_new("PartsCursorWhole").expect("the key of the field is valid");

        let cases = copies
            .parts
            .chunk_by(|left, right| left.place.variant == right.place.variant)
            .map(|parts| MirPartsCase {
                variant: parts[0].place.variant,
                parts: parts.iter().map(mir_part).collect(),
            })
            .collect();

        let parts = MirParts {
            next,
            whole_field: symbols
                .declaration_symbol(&key)
                .expect("the cursor of a loop over parts has its catalog fields"),
            probe: copies.probe,
            cases,
        };

        bray_lowering::repeat_for_parts(self.semantic_value_store()?, &body, &parts).map_err(Into::into)
    }
}

fn mir_part(part: &PartCopy) -> MirPart {
    let projection = match part.place.variant {
        Some(variant) => MirProjectionKind::ActiveUnionPayloadElement {
            variant,
            ordinal: SymbolOrdinal::new(part.place.position),
        },
        None => MirProjectionKind::TupleField(part.place.position),
    };

    MirPart {
        projection,
        ty: part.ty,
        substitution: part.substitution,
    }
}
