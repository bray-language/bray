use std::collections::BTreeMap;
use std::num::NonZeroU16;

use bray_codegen::{
    CodegenAbiPiece, CodegenAbiScalar, CodegenAggregateCoercion, CodegenFieldLayout, CodegenParameterMapping,
    CodegenTarget, CodegenTypeKind, CodegenTypeMapping,
};
use bray_symbols::{CallableAbi, TypeId};
use bray_target::{ObjectFormat, TargetArchitecture};

use super::value::transparent_storage;
use crate::compilation::CodegenPreparationError;

pub(super) fn applies(abi: CallableAbi, target: &CodegenTarget) -> bool {
    abi != CallableAbi::Bray
        && target.machine().architecture() == TargetArchitecture::X86_64
        && target.machine().object_format() != ObjectFormat::Coff
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Content {
    Integer,
    Pointer,
    Float,
}

/// What one register of an aggregate holds.
#[derive(Clone, Copy, Default)]
struct Eightbyte {
    integer: bool,
    pointer: bool,
    float: bool,
    occupied: u16,
    double: bool,
}

/// Selects the registers of an aggregate, or returns nothing when a pointer to the aggregate is passed.
///
/// Bray's own functions follow the same classes. They also accept values whose class the C ABI leaves open, because both
/// sides of such a call come from this compiler.
pub(super) fn coercion(
    ty: TypeId,
    abi: CallableAbi,
    mappings: &BTreeMap<TypeId, CodegenTypeMapping>,
) -> Result<Option<CodegenAggregateCoercion>, CodegenPreparationError> {
    let layout = mappings[&ty].layout().expect("ABI values have sized layouts");

    if layout.size() == 0 || layout.size() > 16 {
        return Ok(None);
    }

    let mut classes = [Eightbyte::default(); 2];

    if !classify(ty, 0, abi, mappings, &mut classes)? {
        return Ok(None);
    }

    if abi == CallableAbi::Bray
        && let Some(pieces) = scalar_pair(ty, mappings)
    {
        return Ok(Some(CodegenAggregateCoercion::new(pieces)));
    }

    let pieces = classes
        .into_iter()
        .enumerate()
        .filter_map(|(index, class)| {
            let scalar = if class.occupied == 0 {
                return None;
            } else if class.pointer && !class.integer && !class.float {
                CodegenAbiScalar::Pointer
            } else if class.integer || class.pointer {
                CodegenAbiScalar::Integer(NonZeroU16::new(class.occupied * 8).expect("occupied integer class"))
            } else if class.double {
                CodegenAbiScalar::Float64
            } else if class.occupied > 4 {
                CodegenAbiScalar::Float32Pair
            } else {
                CodegenAbiScalar::Float32
            };

            Some(CodegenAbiPiece { offset_bytes: index as u64 * 8, scalar })
        })
        .collect::<Vec<_>>();

    Ok((!pieces.is_empty()).then(|| CodegenAggregateCoercion::new(pieces)))
}

fn classify(
    ty: TypeId,
    offset: u64,
    abi: CallableAbi,
    mappings: &BTreeMap<TypeId, CodegenTypeMapping>,
    classes: &mut [Eightbyte; 2],
) -> Result<bool, CodegenPreparationError> {
    let mapping = &mappings[&ty];
    let layout = mapping.layout().expect("ABI fields have sized layouts");

    if !offset.is_multiple_of(layout.alignment().get()) {
        return Ok(false);
    }

    match mapping.kind() {
        CodegenTypeKind::Aggregate(fields) => {
            if fields.is_empty() && layout.size() != 0 && abi != CallableAbi::Bray {
                // Size and alignment alone cannot distinguish INTEGER from SSE storage.
                return Err(CodegenPreparationError::UnsupportedType(ty));
            }

            if fields.is_empty() {
                occupy(classes, offset, layout.size(), Content::Integer);

                return Ok(true);
            }

            classify_fields(fields, offset, abi, mappings, classes)
        }
        CodegenTypeKind::Nullable { element, .. } => classify(*element, offset, abi, mappings, classes),
        CodegenTypeKind::Array { element, length } => {
            let stride = mappings[element].layout().expect("array element layout").size();

            if stride != 0 {
                for index in 0..*length {
                    if !classify(*element, offset + index * stride, abi, mappings, classes)? {
                        return Ok(false);
                    }
                }
            }

            Ok(true)
        }
        CodegenTypeKind::Union { tag, variants, .. } => {
            if let Some(tag) = tag
                && !classify(*tag, offset, abi, mappings, classes)?
            {
                return Ok(false);
            }

            for variant in variants.iter() {
                if !classify_fields(variant.fields(), offset, abi, mappings, classes)? {
                    return Ok(false);
                }
            }

            Ok(true)
        }
        CodegenTypeKind::Unit => Ok(true),
        CodegenTypeKind::Boolean
        | CodegenTypeKind::SignedInteger(_)
        | CodegenTypeKind::UnsignedInteger(_)
        | CodegenTypeKind::Pointer { .. }
        | CodegenTypeKind::Callable(_)
        | CodegenTypeKind::Float(_) => {
            let content = match mapping.kind() {
                CodegenTypeKind::Pointer { .. } | CodegenTypeKind::Callable(_) => Content::Pointer,
                CodegenTypeKind::Float(_) if matches!(layout.size(), 4 | 8) => Content::Float,
                CodegenTypeKind::Float(_) if abi != CallableAbi::Bray => {
                    return Err(CodegenPreparationError::UnsupportedType(ty));
                }
                _ => Content::Integer,
            };

            occupy(classes, offset, layout.size(), content);

            Ok(true)
        }
        CodegenTypeKind::Opaque | CodegenTypeKind::UnsizedSlice { .. } | CodegenTypeKind::UnsizedTraitView => {
            panic!("ABI classification requires a value with a size: {ty:?}")
        }
    }
}

/// Returns the two numbers or pointers that make up a value, if it has exactly two.
///
/// Both could share a register, but then every inlined function packs them and its caller takes them apart again. LLVM
/// can't remove that when the function has several results.
fn scalar_pair(ty: TypeId, mappings: &BTreeMap<TypeId, CodegenTypeMapping>) -> Option<[CodegenAbiPiece; 2]> {
    let mut pieces = Vec::new();

    add_scalars(ty, 0, mappings, &mut pieces)?;
    pieces.sort_unstable();

    let [(first, end), (second, _)] = pieces[..] else {
        return None;
    };

    (end <= second.offset_bytes).then_some([first, second])
}

/// Adds the numbers and pointers of a value with the position after each of them, or returns nothing for other values.
fn add_scalars(
    ty: TypeId,
    offset: u64,
    mappings: &BTreeMap<TypeId, CodegenTypeMapping>,
    pieces: &mut Vec<(CodegenAbiPiece, u64)>,
) -> Option<()> {
    let mapping = &mappings[&ty];
    let size = mapping.layout().expect("ABI fields have sized layouts").size();

    let scalar = match mapping.kind() {
        CodegenTypeKind::Unit => return Some(()),
        CodegenTypeKind::Aggregate(fields) if !fields.is_empty() => {
            return fields
                .iter()
                .try_for_each(|field| add_scalars(field.ty(), offset + field.offset_bytes(), mappings, pieces));
        }
        CodegenTypeKind::Nullable { element, .. } => return add_scalars(*element, offset, mappings, pieces),
        CodegenTypeKind::Union { tag, variants, .. } => {
            if let Some(tag) = tag {
                add_scalars(*tag, offset, mappings, pieces)?;
            }

            return variants
                .iter()
                .flat_map(|variant| variant.fields())
                .try_for_each(|field| add_scalars(field.ty(), offset + field.offset_bytes(), mappings, pieces));
        }
        CodegenTypeKind::Pointer { .. } | CodegenTypeKind::Callable(_) if size == 8 => CodegenAbiScalar::Pointer,
        CodegenTypeKind::Float(_) if size == 4 => CodegenAbiScalar::Float32,
        CodegenTypeKind::Float(_) if size == 8 => CodegenAbiScalar::Float64,
        CodegenTypeKind::Boolean
        | CodegenTypeKind::SignedInteger(_)
        | CodegenTypeKind::UnsignedInteger(_)
        | CodegenTypeKind::Float(_)
            if matches!(size, 1..=8) =>
        {
            CodegenAbiScalar::Integer(NonZeroU16::new(size as u16 * 8).expect("a number has bits"))
        }
        _ => return None,
    };

    let piece = (CodegenAbiPiece { offset_bytes: offset, scalar }, offset + size);

    // Variants of a union can have the same scalar at the same place.
    if !pieces.contains(&piece) {
        pieces.push(piece);
    }

    Some(())
}

fn occupy(classes: &mut [Eightbyte; 2], offset: u64, size: u64, content: Content) {
    for byte in offset..offset + size {
        let index = usize::try_from(byte / 8).expect("eightbyte index");
        let class = classes.get_mut(index).expect("classified aggregate fits two eightbytes");

        class.integer |= content == Content::Integer;
        class.pointer |= content == Content::Pointer;
        class.float |= content == Content::Float;
        class.double |= content == Content::Float && size == 8;
        class.occupied = class.occupied.max((byte % 8 + 1) as u16);
    }
}

fn classify_fields(
    fields: &[CodegenFieldLayout],
    offset: u64,
    abi: CallableAbi,
    mappings: &BTreeMap<TypeId, CodegenTypeMapping>,
    classes: &mut [Eightbyte; 2],
) -> Result<bool, CodegenPreparationError> {
    for field in fields {
        if !classify(field.ty(), offset + field.offset_bytes(), abi, mappings, classes)? {
            return Ok(false);
        }
    }

    Ok(true)
}

pub(super) struct Registers {
    integers: usize,
    vectors: usize,
}

impl Registers {
    pub(super) fn new(indirect_result: bool) -> Self {
        Self {
            integers: 6 - usize::from(indirect_result),
            vectors: 8,
        }
    }

    pub(super) fn consume(
        &mut self,
        parameter: &CodegenParameterMapping,
        mappings: &BTreeMap<TypeId, CodegenTypeMapping>,
    ) -> bool {
        let (integers, vectors) = match parameter {
            CodegenParameterMapping::Direct { coercion: Some(coercion), .. } => {
                let integers = coercion
                    .pieces()
                    .iter()
                    .filter(|piece| matches!(piece.scalar, CodegenAbiScalar::Integer(_) | CodegenAbiScalar::Pointer))
                    .count();

                (integers, coercion.pieces().len() - integers)
            }
            CodegenParameterMapping::Direct { ty, .. } => {
                let mapping = &mappings[&transparent_storage(*ty, mappings)];

                if matches!(mapping.kind(), CodegenTypeKind::Float(_)) {
                    (0, 1)
                } else {
                    (
                        mapping.layout().expect("direct parameter layout").size().div_ceil(8) as usize,
                        0,
                    )
                }
            }
            CodegenParameterMapping::Ignore | CodegenParameterMapping::Indirect { .. } => {
                return true;
            }
        };

        if integers > self.integers || vectors > self.vectors {
            return false;
        }

        self.integers -= integers;
        self.vectors -= vectors;

        true
    }
}
