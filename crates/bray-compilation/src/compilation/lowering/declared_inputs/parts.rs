use std::sync::Arc;

use bray_binder::SymbolQueryProvider;
use bray_bound_tree::BoundUnitKey;
use bray_checker::flow::{DeclaredInputs, ElementBound, InputPart, PlacedPart, PlacedPath, PlacedStep};
use bray_ir::{
    MirFieldReference, MirOperation, MirOperationId, MirOperationKind, MirProjection, MirProjectionKind,
    MirStorageKind, MirUnit,
};
use bray_symbols::{
    AccessPathBound, AccessPathStep, SemanticValueStore, StructFieldTypeQuery, SymbolQueryRequest, TypeData, TypeId,
};

use super::callable::{Callee, CalleeInputs, input_position};
use super::stored::raw_pointer_target;
use crate::compilation::Compilation;
use crate::compilation::binder::{CompilationBindingContext, binding_query_error};
use crate::fact::{CancellationToken, FactQueryError};

/// The parts of inputs that the declarations of a body's calls name, for each call whose declaration names any, and those
/// that the body's own declaration names.
type BodyParts = (Vec<(MirOperationId, Box<[PlacedPart]>)>, Box<[PlacedPart]>);

impl Compilation {
    /// Returns the parts of inputs that the declarations of the callables that operations run name, for each such
    /// operation in order, and those that the body's declaration names. Each part comes as the projections behind the input's borrow, with
    /// their types in the body.
    pub(in crate::compilation::lowering) fn placed_parts(
        &self,
        mir: &MirUnit,
        key: &BoundUnitKey,
        own: Option<&DeclaredInputs>,
        callee: &dyn Fn(&MirOperationKind) -> Option<Callee>,
        declared: &CalleeInputs,
        cancellation: &CancellationToken,
    ) -> Result<BodyParts, FactQueryError> {
        let mut calls = Vec::new();

        for (id, operation) in mir.operations_with_ids() {
            let Some(declared) = callee(operation.kind()).map(|callee| &declared[&callee]) else {
                continue;
            };

            if !declared.parts.is_empty() {
                let input = |position| Some(given_type(mir, operation, position));

                calls.push((
                    id,
                    self.part_projections(&declared.parts, declared.first_parameter, input, cancellation)?,
                ));
            }
        }

        let body = match own {
            Some(own) if !own.parts.is_empty() => {
                let types = self.input_types(key, cancellation)?;

                // A body has storage only for the inputs that it uses. A part of another input is never kept or written, but
                // its value can still select an element.
                let input = |position| {
                    used_input(mir, position)
                        .or_else(|| types.get(usize::try_from(position).expect("a position fits")).copied())
                };

                self.part_projections(&own.parts, own.first_parameter, input, cancellation)?
                    .into_iter()
                    .filter(|part| used_input(mir, part.position).is_some())
                    .collect()
            }
            _ => Box::default(),
        };

        Ok((calls, body))
    }

    /// Returns the way to each part of an input with the types in the body, where `input` gives the type of each input that
    /// has one in the body. `first` is the position of the first parameter.
    pub(in crate::compilation::lowering) fn part_projections(
        &self,
        parts: &[InputPart<Arc<[AccessPathStep]>>],
        first: u32,
        input: impl Fn(u32) -> Option<TypeId>,
        cancellation: &CancellationToken,
    ) -> Result<Box<[PlacedPart]>, FactQueryError> {
        let walk = PartWalk {
            compilation: self,
            values: self.semantic_value_store()?,
            context: self.binding_context(cancellation)?,
            first,
            input: &input,
            cancellation,
        };

        let mut projected = Vec::with_capacity(parts.len());

        for part in parts {
            let Some(ty) = input(part.position) else {
                continue;
            };

            projected.push(InputPart {
                position: part.position,
                path: walk.path(ty, &part.path)?,
                kept: part.kept,
                shared: part.shared,
                written: part.written,
            });
        }

        Ok(projected.into())
    }

    /// Returns the way that some steps from a static of a type lead to storage, where `first` and `input` tell about the
    /// inputs of the callable that names the static as for `part_projections`.
    pub(super) fn static_projections(
        &self,
        ty: TypeId,
        steps: &[AccessPathStep],
        first: u32,
        input: &dyn Fn(u32) -> Option<TypeId>,
        cancellation: &CancellationToken,
    ) -> Result<PlacedPath, FactQueryError> {
        let walk = PartWalk {
            compilation: self,
            values: self.semantic_value_store()?,
            context: self.binding_context(cancellation)?,
            first,
            input,
            cancellation,
        };

        walk.path(ty, steps)
    }
}

/// Returns the type of what an operation that runs a callable gives it for an input.
pub(super) fn given_type(mir: &MirUnit, operation: &MirOperation, position: u32) -> TypeId {
    let argument = operation
        .kind()
        .callable_input(position)
        .expect("an operation that runs a callable gives every input");

    mir.operand_type(argument).expect("an argument belongs to its body")
}

/// Returns the type of the storage of an input, when the body uses it.
fn used_input(mir: &MirUnit, position: u32) -> Option<TypeId> {
    mir.storages()
        .iter()
        .find(|storage| {
            matches!(
                *storage.kind(),
                MirStorageKind::Parameter(at) | MirStorageKind::BorrowedParameter(at) if at == position
            )
        })
        .map(|storage| storage.ty())
}

/// Places the paths of the clauses of a declaration in a body.
struct PartWalk<'walk> {
    compilation: &'walk Compilation,
    values: &'walk SemanticValueStore,
    context: CompilationBindingContext<'walk>,
    /// The position of the first parameter.
    first: u32,
    input: &'walk dyn Fn(u32) -> Option<TypeId>,
    cancellation: &'walk CancellationToken,
}

impl PartWalk<'_> {
    /// Returns the way that some steps from an input of a type lead.
    ///
    /// The projections start behind the input's borrow, so a leading `.*` of a borrowed input adds none. A field step
    /// selects on the target of a borrow. An index or a range ends the way at the storage of the elements, and the steps from
    /// there on come separately. A step through a box ends it at the storage that holds the box. The steps from there on
    /// count only when they select elements.
    fn path(&self, input: TypeId, steps: &[AccessPathStep]) -> Result<PlacedPath, FactQueryError> {
        let (ty, steps) = match *self.values.type_data(input) {
            TypeData::Borrow { target, .. } => (target, steps.strip_prefix(&[AccessPathStep::Target]).unwrap_or(steps)),
            _ => (input, steps),
        };

        let mut placed = PlacedWay {
            ty,
            way: Vec::with_capacity(steps.len()),
            selected: Vec::new(),
        };

        for (step, rest) in steps.iter().zip(1..).map(|(step, next)| (step, &steps[next..])) {
            if !matches!(step, AccessPathStep::Target) {
                loop {
                    match *self.values.type_data(placed.ty) {
                        TypeData::Borrow { target, .. } => placed.add(MirProjectionKind::Dereference, target),
                        TypeData::OwnedIndirection { target, .. } if !placed.selected.is_empty() => {
                            placed.add(MirProjectionKind::OwnedTarget, target);
                        }
                        _ => break,
                    }
                }
            }

            let raw_target = raw_pointer_target(self.compilation, self.values, placed.ty);

            match (step, self.values.type_data(placed.ty)) {
                (_, TypeData::OwnedIndirection { .. })
                    if placed.selected.is_empty() && !rest.iter().any(AccessPathStep::selects_elements) =>
                {
                    break;
                }
                (AccessPathStep::Target, TypeData::OwnedIndirection { target, .. }) => {
                    placed.add(MirProjectionKind::OwnedTarget, *target);
                }
                (AccessPathStep::Field(field), TypeData::Named { substitution, .. }) => {
                    let template = self
                        .context
                        .resolve_symbol_query(SymbolQueryRequest::<StructFieldTypeQuery>::new(*field))
                        .map_err(binding_query_error)?;

                    let ty =
                        self.compilation
                            .resolve_codegen_type(template.value(), *substitution, self.cancellation)?;

                    placed.add(MirProjectionKind::Field(MirFieldReference::Struct(*field)), ty);
                }
                (AccessPathStep::TupleElement(index), TypeData::Tuple(elements)) => {
                    let element = elements[index.to_index().expect("a tuple element position fits")];

                    placed.add(MirProjectionKind::TupleField(index.raw()), element);
                }
                (AccessPathStep::Target, TypeData::Borrow { target, .. }) => {
                    placed.add(MirProjectionKind::Dereference, *target);
                }
                (AccessPathStep::Target, _) if let Some(target) = raw_target => {
                    placed.add(MirProjectionKind::Dereference, target);
                }
                (AccessPathStep::Element(_) | AccessPathStep::Range(..), data) => {
                    let element = match (raw_target, data) {
                        (Some(target), _) => {
                            placed.add(MirProjectionKind::Dereference, target);

                            target
                        }
                        (None, TypeData::Array { element, .. } | TypeData::Slice(element)) => *element,
                        (None, data) => panic!("only a sequence has elements, not {data:?}"),
                    };

                    self.select(&mut placed, step, element)?;
                }
                (step, data) => panic!("a clause entry's step {step:?} applies to its value, not to {data:?}"),
            }
        }

        Ok(PlacedPath {
            way: placed.way.into(),
            selected: placed.selected.into(),
        })
    }

    /// Adds the step to the elements that an index or a range selects.
    fn select(&self, placed: &mut PlacedWay, step: &AccessPathStep, element: TypeId) -> Result<(), FactQueryError> {
        let sequence = placed.ty;

        let bound = |bound: &Option<AccessPathBound>| bound.as_ref().map(|bound| self.bound(bound)).transpose();

        let (step, ty) = match step {
            AccessPathStep::Element(index) => {
                let index = self.bound(index)?;

                (PlacedStep::Element { index, sequence, element }, element)
            }
            AccessPathStep::Range(start, end) => {
                let elements = self.values.intern_type(TypeData::Slice(element))?;

                (PlacedStep::Range { start: bound(start)?, end: bound(end)?, elements }, elements)
            }
            step => panic!("{step:?} selects no elements"),
        };

        placed.selected.push(step);
        placed.ty = ty;

        Ok(())
    }

    /// Returns an index or a bound with the types of the body.
    fn bound(&self, bound: &AccessPathBound) -> Result<ElementBound, FactQueryError> {
        let path = match bound {
            AccessPathBound::Literal(value) => return Ok(ElementBound::Literal(*value)),
            AccessPathBound::Path(path) => path,
        };

        let position = input_position(*path.root(), self.first);

        let Some((position, ty)) = position.and_then(|position| Some((position, (self.input)(position)?))) else {
            return Ok(ElementBound::Unnamed);
        };

        let PlacedPath { way, selected } = self.path(ty, path.steps())?;

        Ok(if selected.is_empty() {
            ElementBound::Input { position, way }
        } else {
            ElementBound::Unnamed
        })
    }
}

/// The way that some steps have led so far.
struct PlacedWay {
    /// The type of what it leads to.
    ty: TypeId,
    way: Vec<MirProjection>,
    /// The steps from the first one that selects elements on.
    selected: Vec<PlacedStep>,
}

impl PlacedWay {
    fn add(&mut self, kind: MirProjectionKind, ty: TypeId) {
        let projection = MirProjection::new(kind, self.ty, ty);

        if self.selected.is_empty() && *projection.kind() != MirProjectionKind::OwnedTarget {
            self.way.push(projection);
        } else {
            self.selected.push(PlacedStep::Part(projection));
        }

        self.ty = ty;
    }
}
