use std::slice::Iter;

use bray_bound_tree::{BoundOperator, CheckedMemoryOperationKind as Kind, StorageProjection};
use bray_ir::{MirOperand, MirOperationKind, MirProjection, MirProjectionKind, MirStorageKind};
use bray_symbols::{AccessPathStep, TypeData, TypeId};
use num_bigint::BigInt;

use super::storage::{Isolations, NamedStorage, SOME_ELEMENTS, WayBack};
use crate::execution_guarantees::parts::{original, overlay, part_of};
use crate::flow::apart::{Selected, selects_elements};
use crate::flow::dataflow::BodyLocation;
use crate::flow::known::{compare, integer};
use crate::flow::loans::{ElementBound, PlacedStep, is_behind_reference};
use crate::flow::parts::component;
use crate::flow::promises::{ChangedPlace, PlaceStart};
use crate::flow::writes::WriteSet;
use crate::{ExecutionCondition, ExecutionConditionKind};

impl Isolations<'_, '_> {
    /// Whether a change of a place stays in the body's own storage and in the parts of the inputs and the statics that its
    /// declaration lets it change.
    ///
    /// Terms don't tell a reference from its target. So the place that holds a reference and what the reference leads to
    /// each have their own way, and the declaration has to allow both when both can change. Returns nothing when no term
    /// names the place.
    pub(in crate::flow::known) fn stays_in_written_parts(
        &self,
        permitted: &WriteSet,
        location: BodyLocation,
        changed: &ChangedPlace,
        proves: &mut dyn FnMut(&ExecutionCondition) -> bool,
    ) -> Option<bool> {
        let loans = self.loans();
        let path = self.path_of(changed.at, &changed.path, &changed.selected);

        let given_value = match &changed.from {
            PlaceStart::Value(given) => given,
            PlaceStart::Memory(pointer) => {
                let place = self.raw_place(changed.at, pointer, &path, proves)?;

                // What a static leads to belongs to the storage outside the program as a whole.
                self.input_position(place.storage)?;

                return Some(self.is_written(permitted, &place, proves));
            }
            PlaceStart::Storage(storage) => {
                let mut writes = |path: &[ChangedStep]| {
                    let mut place = WayBack::default().from(*storage);

                    place.extend(path);

                    self.is_written(permitted, &place, proves)
                };

                // What lies in a range of elements is written when the whole range is.
                let range = path
                    .iter()
                    .rposition(|step| matches!(step.kind, StepKind::Elements(Some(Selected::Range { .. }))));

                return Some(range.is_some_and(|range| writes(&path[..=range])) || writes(&path));
            }
        };

        let given = self.type_of(given_value);

        let ty = match path.last() {
            Some(last) => last.ty,
            None => self.target_type(given)?,
        };

        let leads_on = changed.reaches_further && loans.carries_borrows(ty);

        let is_local = self.lies_in_local_storage(changed.at, given_value, &changed.path);

        if is_local && !leads_on {
            return Some(true);
        }

        // No term names what a raw pointer leads to, but the steps from there tell where a place lies.
        let reference = path.iter().rposition(|step| matches!(step.kind, StepKind::Dereference));

        let (way, within) = path.split_at(reference.map_or(0, |reference| reference + 1));

        if loans.is_raw_pointer(given) && (leads_on || !way.is_empty()) {
            return None;
        }

        let mut name = self.target_name(changed.at, given_value);
        let mut held = self.premises.terms.observed_at(changed.at, given_value);

        for step in way {
            name = step.of(&name)?;
            held = step.of(&held)?;
        }

        let mut place = if loans.is_raw_pointer(given) {
            self.named_storage(given_value, &name)?
        } else {
            self.way_from(
                &name,
                if within.is_empty() {
                    WayBack::to_holder(ty)
                } else {
                    WayBack::default()
                },
            )?
        };

        place.extend(within);

        let is_own = is_local || !place.is_behind() && self.input_position(place.storage).is_some();

        if !is_own && !self.is_written(permitted, &place, proves) {
            return Some(false);
        }

        if !leads_on {
            return Some(true);
        }

        // What the place leads to has to lie where it lay at the start.
        let contents_of = |whole: &ExecutionCondition| {
            within
                .iter()
                .try_fold(whole.clone(), |whole, step| step.of(&whole))
                .unwrap_or_else(ExecutionCondition::unknown)
        };

        let is_reference = matches!(self.premises.constants.type_data(ty), TypeData::Borrow { .. });

        let reached = if !is_reference {
            place
        } else if within.is_empty() {
            self.way_from(&name, WayBack::default())?
        } else {
            place.steps.push(AccessPathStep::Target);

            place
        };

        let contents = contents_of(&name);

        let is_original =
            reached.is_shared || !contents.contains_unknown() && contents == contents_of(&original(&name));

        Some(
            is_original
                && (reached.is_shared || self.names_changes(&contents_of(&held)))
                && self.shows_borrows(location, ty)
                && self.is_written(permitted, &reached, proves),
        )
    }

    /// Whether the body's declaration lets it change a place that an input or a static leads to.
    fn is_written(
        &self,
        permitted: &WriteSet,
        place: &NamedStorage,
        proves: &mut dyn FnMut(&ExecutionCondition) -> bool,
    ) -> bool {
        let loans = self.loans();

        if let Some(position) = self.input_position(place.storage)
            && !loans.names_parts(place.storage)
        {
            return permitted.includes(position);
        }

        let written = loans.written_parts(place.storage).chain(loans.written_elements(place.storage));

        self.lies_in_any(place, written, proves)
    }

    /// Whether a place lies in one of some parts that the body's declaration names.
    pub(super) fn lies_in_any<'part>(
        &self,
        place: &NamedStorage,
        mut parts: impl Iterator<Item = (&'part [MirProjection], &'part [PlacedStep])>,
        proves: &mut dyn FnMut(&ExecutionCondition) -> bool,
    ) -> bool {
        parts.any(|(part, selected)| self.lies_in(place, part, selected, proves).unwrap_or(false))
    }

    /// Whether a place lies in a part of an input or a static that the body's declaration names by a way to it and the steps from
    /// there. Returns nothing when no term names an index of the declaration.
    fn lies_in(
        &self,
        place: &NamedStorage,
        part: &[MirProjection],
        selected: &[PlacedStep],
        proves: &mut dyn FnMut(&ExecutionCondition) -> bool,
    ) -> Option<bool> {
        let mut steps = place.steps.iter();
        let mut elements = place.selected.iter();

        let mut has_elements = |steps: &mut Iter<'_, AccessPathStep>, around: &Selected| {
            if steps.next() != Some(&SOME_ELEMENTS) {
                return Some(false);
            }

            let there = elements.next().expect("each step to elements says what it selects").as_ref();

            Some(there?.lies_in(around)?.iter().all(&mut *proves))
        };

        let mut named = named_steps(part, selected).peekable();

        while let Some(step_there) = named.next() {
            let is_within = match step_there {
                Ok(projection) if steps.next() != Some(&step(projection.kind())) => Some(false),
                // The target of a raw pointer is the first element that it addresses.
                Ok(projection)
                    if self.is_raw(projection) && !self.selects_beside(projection, named.peek().map(selection)) =>
                {
                    has_elements(&mut steps, &self.position(0)?)
                }
                Ok(_) => continue,
                Err(PlacedStep::Element { index, .. }) => {
                    has_elements(&mut steps, &Selected::One(self.bound(None, index)?))
                }
                Err(PlacedStep::Range { start, end, .. }) => {
                    has_elements(&mut steps, &self.range(None, start.as_ref(), end.as_ref())?)
                }
                Err(PlacedStep::Part(_)) => unreachable!("a part is a projection"),
            };

            if is_within != Some(true) {
                return is_within;
            }
        }

        Some(true)
    }

    /// Whether the way to a place goes on from a raw pointer among the elements that it addresses, and not in its target.
    fn selects_beside(&self, target: &MirProjection, next: Option<(bool, TypeId)>) -> bool {
        next.is_some_and(|(is_selection, ty)| {
            is_selection
                && (ty == target.result_type()
                    || *self.premises.constants.type_data(ty) == TypeData::Slice(target.result_type()))
        })
    }

    /// Returns the place that a memory operation reaches through a raw pointer, with the way from there, when a term names
    /// where the pointer comes from. The step to the memory comes with the elements that the operation reaches.
    pub(super) fn raw_place(
        &self,
        at: BodyLocation,
        pointer: &MirOperand,
        within: &[ChangedStep],
        proves: &mut dyn FnMut(&ExecutionCondition) -> bool,
    ) -> Option<NamedStorage> {
        let BodyLocation::Operation(operation) = at else {
            panic!("only an operation reaches raw memory: {at:?}");
        };

        // The terms of storage don't name what a copied value contains.
        let name = self.target_term(at, pointer, self.premises.terms);
        let ty = self.type_of(pointer);
        let position = |operand| self.premises.terms.operand_at(at, operand);

        let MirOperationKind::Memory(memory) = self.premises.operation(operation).kind() else {
            return self.called_place(name, ty, within);
        };

        let base = self.pointer_base(name, ty)?;

        let selected = base.start.and_then(|start| match (memory.kind(), memory.operands()) {
            (Kind::BorrowFrom { .. } | Kind::Write { .. } | Kind::VolatileWrite { .. }, _) => {
                Some(Selected::One(start))
            }
            // The pointer addresses the first element of the range already.
            (Kind::BorrowRangeFrom { .. }, [_, _, first, end]) => {
                let is_first = compare(BoundOperator::Equal, start, position(first));

                proves(&is_first).then(|| Selected::Range {
                    start: Some(position(first)),
                    end: Some(position(end)),
                })
            }
            (Kind::Copy { .. }, [_, _, count]) => Some(Selected::Range {
                start: Some(start.clone()),
                end: Some(start.plus(position(count))),
            }),
            _ => None,
        });

        self.addressed_place(&base.name, selected, within)
    }

    /// Returns the place behind a raw pointer with this name, by the elements it lies in and the way from there.
    fn addressed_place(
        &self,
        pointer: &ExecutionCondition,
        selected: Option<Selected>,
        within: &[ChangedStep],
    ) -> Option<NamedStorage> {
        let mut place = self.way_from(pointer, WayBack::to_address())?;

        place.select(selected);
        place.extend(within);

        Some(place)
    }

    /// Returns the place that a call changes in what a value that it gets leads to. The value has the name, and `way` has the
    /// steps from there.
    fn called_place(&self, name: ExecutionCondition, ty: TypeId, way: &[ChangedStep]) -> Option<NamedStorage> {
        let follow = |way: &[ChangedStep]| way.iter().try_fold(name.clone(), |whole, step| step.of(&whole));

        let Some(raw) = way.iter().rposition(|step| step.is_raw) else {
            // The call can change everything that the place leads to.
            let place = self.pointer_base(follow(way)?, ty)?.name;

            return self.way_from(&place, WayBack::default());
        };

        let [
            ChangedStep { kind: StepKind::Elements(selected), .. },
            within @ ..,
        ] = &way[raw + 1..]
        else {
            panic!("the way from a raw pointer leads to its elements: {way:?}");
        };

        let pointer = way[..raw].last().map_or(ty, |step| step.ty);
        let base = self.pointer_base(follow(&way[..raw])?, pointer)?;
        let around = base.start.map(|start| Selected::Range { start: Some(start), end: None });

        self.addressed_place(&base.name, around.and_then(|around| around.within(selected.clone())), within)
    }

    /// Returns the pointer that a pointer of a type was moved from, when `name` is its term.
    fn pointer_base(&self, mut name: ExecutionCondition, ty: TypeId) -> Option<PointerBase> {
        let Some(Selected::One(mut start)) = self.position(0) else {
            return None;
        };

        let mut is_counted = true;

        while let ExecutionConditionKind::Offset { pointer, count, element } = name.kind() {
            is_counted &= self.target_type(ty) == Some(*element);
            start = count.clone().plus(start);
            name = pointer.clone();
        }

        let base = match name.kind() {
            ExecutionConditionKind::Projection(part, whole) => self.part_type(*part, whole),
            _ => self.premises.groups.types().type_of(&name),
        };

        is_counted &= base == Some(ty) && !start.contains_unknown();

        Some(PointerBase { name, start: is_counted.then_some(start) })
    }

    fn range(
        &self,
        call: Option<BodyLocation>,
        start: Option<&ElementBound>,
        end: Option<&ElementBound>,
    ) -> Option<Selected> {
        let bound = |bound: Option<&ElementBound>| match bound {
            Some(bound) => self.bound(call, bound).map(Some),
            None => Some(None),
        };

        Some(Selected::Range { start: bound(start)?, end: bound(end)? })
    }

    /// Returns the value of an index that a declaration names: that of the body when it starts, or that of a call when the
    /// body gets there.
    fn bound(&self, call: Option<BodyLocation>, bound: &ElementBound) -> Option<ExecutionCondition> {
        let (position, way) = match bound {
            ElementBound::Literal(value) => {
                let (_, length) = self.premises.length?;

                return Some(integer(length.ty, BigInt::from(*value)));
            }
            ElementBound::Input { position, way } => (*position, way),
            ElementBound::Unnamed => return None,
        };

        let terms = self.premises.terms;

        let input = match call {
            None => self.entry_of(terms, position),
            Some(at) => {
                let BodyLocation::Operation(call) = at else {
                    return None;
                };

                terms.observed_at(at, self.premises.operation(call).kind().callable_input(position)?)
            }
        };

        way.iter()
            .try_fold(input, |whole, projection| match projection.kind() {
                // The term of a reference stands for its target.
                MirProjectionKind::Dereference => {
                    (!self.loans().is_raw_pointer(projection.source_type())).then_some(whole)
                }
                kind => component(kind).map(|part| part_of(&whole, part)),
            })
            .filter(|value| !value.contains_unknown())
    }

    /// Returns the steps of a way and of what a declaration selects from there, with the values that the indices have at a
    /// location. The indices of the declaration belong to the call there.
    pub(super) fn path_of(&self, at: BodyLocation, way: &[MirProjection], selected: &[PlacedStep]) -> Vec<ChangedStep> {
        let position = |operand: &MirOperand| self.premises.terms.operand_at(at, operand);

        let projected = |projection: &MirProjection| {
            let kind = match projection.kind() {
                MirProjectionKind::Dereference => StepKind::Dereference,
                MirProjectionKind::Index(index) => StepKind::Elements(Some(Selected::One(position(index)))),
                MirProjectionKind::Slice { start, end } => StepKind::Elements(Some(Selected::Range {
                    start: start.as_ref().map(position),
                    end: end.as_ref().map(position),
                })),
                MirProjectionKind::ElementFromStart(index) => StepKind::Elements(self.position((*index).into())),
                kind => component(kind).map_or(StepKind::Elements(None), StepKind::Part),
            };

            ChangedStep {
                kind,
                is_raw: self.loans().is_raw_pointer(projection.source_type()),
                ty: projection.result_type(),
            }
        };

        let mut steps = Vec::with_capacity(way.len() + selected.len());
        let mut named = named_steps(way, selected).peekable();

        while let Some(step) = named.next() {
            steps.push(match step {
                Ok(projection) => projected(projection),
                Err(PlacedStep::Element { index, element, .. }) => ChangedStep {
                    kind: StepKind::Elements(self.bound(Some(at), index).map(Selected::One)),
                    is_raw: false,
                    ty: *element,
                },
                Err(PlacedStep::Range { start, end, elements }) => ChangedStep {
                    kind: StepKind::Elements(self.range(Some(at), start.as_ref(), end.as_ref())),
                    is_raw: false,
                    ty: *elements,
                },
                Err(PlacedStep::Part(_)) => unreachable!("a part is a projection"),
            });

            // The target of a raw pointer is the first element that it addresses.
            if let Ok(projection) = step
                && self.is_raw(projection)
                && !self.selects_beside(projection, named.peek().map(selection))
            {
                steps.push(ChangedStep {
                    kind: StepKind::Elements(self.position(0)),
                    is_raw: false,
                    ty: projection.result_type(),
                });
            }
        }

        steps
    }

    /// Whether the terms of storage tell which borrows in a value the body has replaced, given the term of what the value
    /// contains. They don't tell it after other code changed a value as a whole, because they only have the parts that
    /// the body or a declaration names.
    fn names_changes(&self, contents: &ExecutionCondition) -> bool {
        let (base, parts) = overlay(contents);

        self.way_from(base, WayBack::to_everything()).is_some()
            && parts.iter().all(|(part, held)| {
                let target = self
                    .part_type(*part, base)
                    .map(|ty| self.premises.constants.unborrowed_type(ty));

                target.is_some_and(|ty| !self.loans().carries_borrows(ty)) || self.names_changes(held)
            })
    }

    /// Whether a changed place lies in storage that the body makes itself, without a reference on the way.
    fn lies_in_local_storage(&self, at: BodyLocation, given: &MirOperand, path: &[MirProjection]) -> bool {
        if is_behind_reference(path) {
            return false;
        }

        let reached = self.names.reached_at(at, given);

        !reached.is_empty()
            && reached.iter().all(|place| {
                let storage = self
                    .premises
                    .unit
                    .storage(place.storage())
                    .expect("a borrowed storage belongs to its body");

                matches!(storage.kind(), MirStorageKind::Local | MirStorageKind::Temporary)
                    && !is_behind_reference(place.projections())
            })
    }
}

impl NamedStorage {
    /// Goes on to a part of the place.
    pub(super) fn extend(&mut self, path: &[ChangedStep]) {
        for step in path {
            match &step.kind {
                StepKind::Dereference => self.steps.push(AccessPathStep::Target),
                StepKind::Part(part) => match named_step(*part) {
                    SOME_ELEMENTS => self.select(None),
                    step => self.steps.push(step),
                },
                StepKind::Elements(selected) => self.select(selected.clone()),
            }
        }
    }
}

/// A step to a place that the body changes.
#[derive(Debug)]
pub(super) struct ChangedStep {
    kind: StepKind,
    /// Whether the step starts from a raw pointer.
    is_raw: bool,
    /// The type of what the step leads to.
    ty: TypeId,
}

#[derive(Debug)]
enum StepKind {
    Dereference,
    Part(StorageProjection),
    /// Some elements of a sequence, or a part that no clause can name. It has no selection when no term names it.
    Elements(Option<Selected>),
}

impl ChangedStep {
    fn of(&self, whole: &ExecutionCondition) -> Option<ExecutionCondition> {
        Some(match &self.kind {
            // The term of a reference stands for its target.
            StepKind::Dereference if !self.is_raw => whole.clone(),
            StepKind::Part(part) => part_of(whole, *part),
            StepKind::Elements(Some(Selected::One(index))) => whole.clone().element(index.clone()),
            StepKind::Elements(Some(Selected::Range { start, end })) => whole.clone().slice(start.clone(), end.clone()),
            StepKind::Dereference | StepKind::Elements(None) => return None,
        })
    }
}

/// Returns the steps of a way and of what a declaration selects from there, with each part as a projection.
fn named_steps<'part>(
    way: &'part [MirProjection],
    selected: &'part [PlacedStep],
) -> impl Iterator<Item = Result<&'part MirProjection, &'part PlacedStep>> {
    let selected = selected.iter().map(|step| match step {
        PlacedStep::Part(projection) => Ok(projection),
        step => Err(step),
    });

    way.iter().map(Ok).chain(selected)
}

/// Returns whether a step selects elements, with the type of what it leads to.
fn selection(step: &Result<&MirProjection, &PlacedStep>) -> (bool, TypeId) {
    match step {
        Ok(projection) => (selects_elements(projection.kind()), projection.result_type()),
        Err(PlacedStep::Element { element: ty, .. } | PlacedStep::Range { elements: ty, .. }) => (true, *ty),
        Err(PlacedStep::Part(_)) => unreachable!("a part is a projection"),
    }
}

/// Returns the step to a part. One that no clause can name counts as elements.
fn step(kind: &MirProjectionKind) -> AccessPathStep {
    match kind {
        MirProjectionKind::Dereference => AccessPathStep::Target,
        kind => component(kind).map_or(SOME_ELEMENTS, named_step),
    }
}

fn named_step(part: StorageProjection) -> AccessPathStep {
    match part {
        StorageProjection::ProductField(field) => AccessPathStep::Field(field),
        StorageProjection::TupleElement(position) => AccessPathStep::TupleElement(position),
        StorageProjection::OwnedTarget => AccessPathStep::Target,
        _ => SOME_ELEMENTS,
    }
}

/// A raw pointer that the body got from somewhere.
struct PointerBase {
    name: ExecutionCondition,
    /// How many elements after it the pointer that was made from it addresses, when terms can count them.
    start: Option<ExecutionCondition>,
}
