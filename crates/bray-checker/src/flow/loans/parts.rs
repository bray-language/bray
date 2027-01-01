use bray_ir::{
    MirOperand, MirOperationId, MirOperationKind, MirPlace, MirProjection, MirProjectionKind, MirStorageId,
    MirStorageKind, MirUnit, MirValueId,
};
use bray_symbols::{BorrowKind, SemanticValueStore, TypeData, TypeId};
use hashbrown::HashMap;

use super::super::apart::selects_elements;
use super::super::dense::{DenseIndex, DenseSet};
use super::super::facts::BodyFacts;
use super::declared::{BorrowRules, ElementBound, InputBorrows, PlacedStep};
use super::model::{Loan, LoanId, LoanOrigin};
use super::places::{Loans, is_shared_reference};
use super::state::{is_behind_reference, reference_depth};

/// A part of an input that the declaration of a call names, as a place of the body. When the result can keep a borrow of
/// it, `selected` has the steps from there to what the declaration names.
#[derive(Clone, Debug)]
pub(super) struct CallPart {
    /// The part, behind the borrow that the call gets.
    pub(super) place: MirPlace,
    /// The loan of a borrow that the call makes for the part. A part behind a shared reference that the input holds
    /// gets a shared borrow of the way to that reference, which keeps the input from ending while the result reaches
    /// through it. A part behind a shared reference that the call gets has none, because nothing can change it while
    /// that reference's own borrow lasts.
    pub(super) loan: Option<LoanId>,
    /// Whether the result can keep a borrow of the part.
    pub(super) kept: bool,
    pub(super) selected: Box<[PlacedStep]>,
    /// Whether the call can change the part.
    pub(super) written: bool,
    /// Whether the part lies behind a reference that the lent value holds.
    pub(super) is_behind: bool,
}

/// A part of one of the body's inputs that the body's declaration names. Entries for elements of the same sequence share
/// one part.
#[derive(Clone, Debug)]
struct BodyPart {
    position: u32,
    /// The storage of the input.
    storage: MirStorageId,
    /// The part, behind the input's borrow.
    projections: Box<[MirProjection]>,
    /// The loan of the part, unless the input comes by value. The declaration can only say what the body changes there.
    loan: Option<LoanId>,
    /// What the body's result may keep in the part.
    kept: Vec<KeptElements>,
    /// The steps to each place in the part where the body can change something. Without steps, that is the whole part.
    written: Vec<Box<[PlacedStep]>>,
}

/// What the body's result may keep in a part of an input.
#[derive(Clone, Debug)]
pub(in crate::flow) struct KeptElements {
    /// The steps from the part. Without steps, the result may keep the whole part.
    pub(in crate::flow) selected: Box<[PlacedStep]>,
    /// Whether the result may keep only a shared borrow of it.
    pub(in crate::flow) is_shared: bool,
}

/// The parts of inputs that declarations name, those of the calls of a body and those of the body's own inputs.
#[derive(Clone, Debug, Default)]
pub(super) struct Parts {
    pub(super) calls: HashMap<(MirOperationId, u32), Box<[CallPart]>>,
    body: Box<[BodyPart]>,
}

impl Parts {
    /// Collects the parts that the rules name. `borrow` records a loan of a part with the origin, the place and the kind
    /// of the borrow, and `borrows` gives the place and the kind of each borrow operation's result.
    pub(super) fn new(
        unit: &MirUnit,
        facts: &BodyFacts,
        values: &SemanticValueStore,
        rules: &BorrowRules<'_>,
        borrows: &HashMap<MirValueId, (BorrowKind, &MirPlace)>,
        mut borrow: impl FnMut(LoanOrigin, MirPlace, BorrowKind) -> LoanId,
    ) -> Self {
        let mut calls = HashMap::<_, Vec<_>>::new();

        let passed = PassedPlaces {
            unit,
            values,
            borrows,
            stored: if rules.call_parts.is_empty() {
                HashMap::new()
            } else {
                stored_borrows(unit)
            },
        };

        for (operation_id, parts) in rules.call_parts {
            let operation_id = *operation_id;

            let operation = unit
                .operation(operation_id)
                .expect("an operation with parts belongs to its body")
                .kind();

            for part in parts {
                let argument = operation
                    .callable_input(part.position)
                    .expect("only an operation that runs a callable has parts of inputs, and it gives every input");

                // Without a place that names the part, the call gets the whole input.
                let Some((kind, storage, mut projections, ty)) = passed.lent_place(argument) else {
                    continue;
                };

                let lent = projections.len();

                projections.extend(part.path.way.iter().cloned());

                // What the call only changes needs no borrow after it, so its indices can say where that is.
                if part.written && !part.kept {
                    let index = |bound: &ElementBound| passed.index_of(operation, bound);

                    projections.extend(selected_projections(&part.path.selected, index));
                }

                let ty = projections.last().map_or(ty, MirProjection::result_type);

                let held_reference = projections[lent..]
                    .iter()
                    .position(|projection| is_shared_reference(values, projection))
                    .map(|index| lent + index);

                let is_behind = is_behind_reference(&projections[lent..]);

                let (named_storage, named) = facts.move_paths().named(storage, &projections);

                let place = MirPlace::new(named_storage, named.iter().cloned(), ty);

                let origin = LoanOrigin::Borrow(operation_id);

                // The result keeps the part with the kind of borrow that the declaration says.
                let kind = if part.shared {
                    BorrowKind::Shared
                } else {
                    kind
                };

                let loan = if !named.iter().any(|projection| is_shared_reference(values, projection)) {
                    Some(borrow(origin, place.clone(), kind))
                } else {
                    held_reference.map(|index| {
                        let (storage, way) = facts.move_paths().named(storage, &projections[..index]);

                        let way = MirPlace::new(storage, way.iter().cloned(), projections[index].source_type());

                        borrow(origin, way, BorrowKind::Shared)
                    })
                };

                calls.entry((operation_id, part.position)).or_default().push(CallPart {
                    place,
                    loan,
                    kept: part.kept,
                    selected: if part.kept {
                        part.path.selected.clone()
                    } else {
                        Box::default()
                    },
                    written: part.written,
                    is_behind,
                });
            }
        }

        let mut body = Vec::<BodyPart>::new();

        for part in rules.body_parts {
            let (storage, input) = input_storage(unit, part.position);

            let (kind, mut projections, ty) = match values.type_data(input) {
                TypeData::Borrow { kind, target } => (
                    *kind,
                    vec![MirProjection::new(
                        MirProjectionKind::Dereference,
                        input,
                        *target,
                    )],
                    *target,
                ),
                _ => (BorrowKind::Mutable, Vec::new(), input),
            };

            projections.extend(part.path.way.iter().cloned());

            let known = body
                .iter()
                .position(|known| known.storage == storage && *known.projections == *projections);

            let index = known.unwrap_or_else(|| {
                let is_lent = rules
                    .body
                    .is_none_or(|declared| matches!(declared.input(part.position), InputBorrows::Lent { .. }));

                let ty = projections.last().map_or(ty, MirProjection::result_type);
                let place = MirPlace::new(storage, projections.iter().cloned(), ty);

                body.push(BodyPart {
                    position: part.position,
                    storage,
                    projections: projections.into(),
                    loan: is_lent.then(|| borrow(LoanOrigin::Lent(part.position), place, kind)),
                    kept: Vec::new(),
                    written: Vec::new(),
                });

                body.len() - 1
            });

            if part.kept {
                body[index].kept.push(KeptElements {
                    selected: part.path.selected.clone(),
                    is_shared: part.shared,
                });
            }

            if part.written {
                body[index].written.push(part.path.selected.clone());
            }
        }

        Self {
            calls: calls.into_iter().map(|(key, parts)| (key, parts.into_boxed_slice())).collect(),
            body: body.into(),
        }
    }

    /// Whether the body's declaration names parts of the input in a storage.
    pub(super) fn has_named(&self, storage: MirStorageId) -> bool {
        self.body.iter().any(|part| part.storage == storage)
    }

    /// Returns the parts of an input that a call's declaration names, when it names parts of it.
    pub(super) fn of_call(&self, operation: MirOperationId, position: u32) -> Option<&[CallPart]> {
        self.calls.get(&(operation, position)).map(|parts| &**parts)
    }

    /// Returns the loan of the narrowest part of a body's input that a place lies within, when the body's declaration
    /// names parts of the input.
    pub(super) fn of_input(&self, storage: MirStorageId, projections: &[MirProjection]) -> Option<(u32, LoanId)> {
        self.body
            .iter()
            .filter(|part| {
                part.storage == storage
                    && part.projections.len() <= projections.len()
                    && part
                        .projections
                        .iter()
                        .zip(projections)
                        .all(|(part, projection)| part.kind() == projection.kind())
            })
            .max_by_key(|part| part.projections.len())
            .and_then(|part| Some((part.position, part.loan?)))
    }

    /// Returns whether the body's result may keep only a shared borrow of a place, because the narrowest part of a body's
    /// input that it lies within says so.
    pub(super) fn keeps_shared(&self, storage: MirStorageId, projections: &[MirProjection]) -> bool {
        self.of_input(storage, projections)
            .and_then(|(_, loan)| self.body.iter().find(|part| part.loan == Some(loan)))
            .is_some_and(BodyPart::is_kept_shared)
    }

    /// Returns the loan of the narrowest part of a body's input that a place lies within, when the part lies behind every
    /// reference on the way to the place.
    pub(super) fn behind(&self, storage: MirStorageId, projections: &[MirProjection]) -> Option<(u32, LoanId)> {
        self.of_input(storage, projections).filter(|(_, loan)| {
            self.body
                .iter()
                .find(|part| part.loan == Some(*loan))
                .is_some_and(|part| reference_depth(&part.projections) == reference_depth(projections))
        })
    }

    /// Returns the loan of each part of a body's input that the body's declaration names, with whether the body's result
    /// can keep it.
    pub(super) fn of_storage(&self, storage: MirStorageId) -> impl Iterator<Item = (LoanId, bool)> {
        self.body
            .iter()
            .filter(move |part| part.storage == storage)
            .filter_map(|part| Some((part.loan?, part.is_kept())))
    }

    /// Returns what the body's result may keep in a body's input, by the parts that the body's declaration names, from the
    /// storage of the input on.
    pub(super) fn kept(&self, storage: MirStorageId) -> impl Iterator<Item = (&[MirProjection], &KeptElements)> {
        self.body
            .iter()
            .filter(move |part| part.storage == storage)
            .flat_map(|part| part.kept.iter().map(|kept| (&*part.projections, kept)))
    }

    /// Returns the parts of a body's input in which the body's declaration lets it change something, from the storage of the
    /// input on, with the steps from there when that is only something in some of the elements.
    pub(super) fn written(&self, storage: MirStorageId) -> impl Iterator<Item = (&[MirProjection], &[PlacedStep])> {
        self.body
            .iter()
            .filter(move |part| part.storage == storage)
            .flat_map(|part| part.written.iter().map(|selected| (&*part.projections, &**selected)))
    }

    /// Returns the parts of a body's input that the body's declaration lets it change as a whole.
    pub(super) fn fully_written(&self, storage: MirStorageId) -> impl Iterator<Item = &[MirProjection]> {
        self.written(storage)
            .filter(|(_, selected)| selected.is_empty())
            .map(|(part, _)| part)
    }

    /// Returns whether the body's result can keep a loan of an input, and whether the body can change all that it borrows,
    /// when the body's declaration names parts of the input. A loan of the whole input counts as the part with an empty
    /// path.
    pub(super) fn of_body_loan(&self, loan: LoanId, origin: LoanOrigin) -> Option<(bool, bool)> {
        if let Some(part) = self.body.iter().find(|part| part.loan == Some(loan)) {
            return Some((part.is_kept(), part.is_fully_written()));
        }

        let (LoanOrigin::Lent(position) | LoanOrigin::Contents(position) | LoanOrigin::Pointer(position)) = origin
        else {
            return None;
        };

        let mut parts = self.body.iter().filter(|part| part.position == position).peekable();

        parts.peek()?;

        let whole = parts.find(|part| {
            part.projections
                .iter()
                .all(|projection| *projection.kind() == MirProjectionKind::Dereference)
        });

        Some(whole.map_or((false, false), |part| (part.is_kept(), part.is_fully_written())))
    }
}

impl BodyPart {
    fn is_kept(&self) -> bool {
        !self.kept.is_empty()
    }

    /// Whether the body's result may keep only a shared borrow, whatever it keeps in the part.
    fn is_kept_shared(&self) -> bool {
        self.is_kept() && self.kept.iter().all(|kept| kept.is_shared)
    }

    fn is_fully_written(&self) -> bool {
        self.written.iter().any(|selected| selected.is_empty())
    }
}

/// When the loan of a part of an input also stands for what the references in the part lead to.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum PartsLeadOn {
    /// Never.
    Nowhere,
    /// Only when the part lies behind a reference that the input holds.
    BehindReferences,
    /// Always.
    Everywhere,
}

impl Loans<'_> {
    /// Whether the body's declaration names parts of an input that comes by value.
    pub(in crate::flow) fn names_parts_of_value(&self, input: MirStorageId) -> bool {
        self.parts.body.iter().any(|part| part.storage == input && part.loan.is_none())
    }

    /// Returns these loans for an analysis that tells the loan of a part apart from the borrows that the part holds, or
    /// nothing when every loan of a part stands for the part alone.
    pub(in crate::flow) fn with_parts_apart(&self) -> Option<Self> {
        let leads_on = |part: &BodyPart| part.loan.is_some() && reference_depth(&part.projections) > 1;

        self.parts.body.iter().any(leads_on).then(|| {
            let mut loans = self.clone();

            loans.parts_lead_on = PartsLeadOn::Nowhere;

            loans
        })
    }

    /// Returns the loans that tell which parts of the inputs the body changes, when the body's declaration names parts and
    /// these loans don't tell it. An entry for a part has everything that the references in the part lead to, and the parts
    /// of an input that comes by value have loans of their own.
    pub(in crate::flow) fn for_writes(&self, facts: &BodyFacts) -> Option<Self> {
        let reassigned = self
            .replaced_inputs(facts)
            .into_iter()
            .filter(|replaced| !is_behind_reference(&replaced.way) && !self.names_parts_of_value(replaced.input))
            .map(|replaced| replaced.input)
            .collect::<Box<[_]>>();

        let is_needed = !reassigned.is_empty()
            || self.parts.body.iter().any(|part| {
                let ty = part.projections.last().map(MirProjection::result_type);

                part.loan.is_none() || !part.written.is_empty() && ty.is_some_and(|ty| self.carries_borrows(ty))
            });

        // A borrow of a raw place changes what its pointer leads to, and not what the pointer depends on.
        let without_pointers = self.without_raw_pointers();

        if !is_needed {
            // The loan of an input says nothing about the elements that a borrow has.
            let names_elements = self
                .parts
                .body
                .iter()
                .any(|part| !part.written.is_empty() && !part.is_fully_written());

            if !names_elements {
                return without_pointers;
            }

            return Some(without_pointers.unwrap_or_else(|| self.clone()).following_borrows(facts));
        }

        let mut loans = without_pointers.unwrap_or_else(|| self.clone());

        loans.reassigned = reassigned;
        loans.add_unnamed_parts();
        loans.parts_lead_on = PartsLeadOn::Everywhere;

        Some(loans.with_separate_inputs(facts, |input| self.names_parts_of_value(input)))
    }

    /// Adds a loan for what the body copies from the parts of each lent input that the body's declaration names other parts
    /// of. The body can put a shared borrow from there in a part that it changes, and the borrow still leads to what the
    /// declaration doesn't name.
    fn add_unnamed_parts(&mut self) {
        let mut loans = self.loans.to_vec();

        for (input, _, contents) in &self.inputs {
            if let Some(contents) = contents
                && self.parts.body.iter().any(|part| part.storage == *input && part.loan.is_some())
            {
                loans.push(Loan {
                    kind: BorrowKind::Shared,
                    ..self.loan(*contents).clone()
                });
            }
        }

        let added = (self.len()..loans.len()).map(LoanId::from_index).collect::<Box<[_]>>();
        let mut came_in = self.came_in.grown(loans.len());

        added.iter().for_each(|loan| came_in.insert(*loan));

        self.loans = loans.into_boxed_slice();
        self.came_in = came_in;
        self.unnamed = added;
    }

    /// Returns the loan of what the body copies from the parts of an input that its declaration doesn't name, for a place
    /// that has only such parts.
    pub(super) fn unnamed_at(&self, storage: MirStorageId, projections: &[MirProjection]) -> Option<LoanId> {
        self.unnamed_of(storage).filter(|_| {
            self.reassigned.contains(&storage)
                || self
                    .parts
                    .written(storage)
                    .all(|(part, _)| !lies_within(projections, part) && !lies_within(part, projections))
        })
    }

    /// Returns the loan of what the body copies from the parts of an input that its declaration doesn't name, for a place
    /// that has such parts.
    pub(super) fn unnamed_within(&self, storage: MirStorageId, projections: &[MirProjection]) -> Option<LoanId> {
        self.unnamed_of(storage).filter(|_| {
            self.reassigned.contains(&storage)
                || !self.parts.fully_written(storage).any(|part| lies_within(projections, part))
        })
    }

    /// Adds the loans of what the body copies from the parts of inputs that its declaration doesn't name, for a copy of a
    /// place behind a reference in `storage`. The reference holds the loans in `held`, and `copied` has what the copy may
    /// hold.
    ///
    /// A reference in other storage than the input can lead anywhere behind what its loans borrow, whatever its type is.
    pub(super) fn add_unnamed_behind(
        &self,
        storage: MirStorageId,
        held: &DenseSet<LoanId>,
        copied: &mut DenseSet<LoanId>,
    ) {
        if self.unnamed.is_empty() {
            return;
        }

        for loan in held.iter().filter(|loan| !self.came_in_with(*loan, storage)) {
            let place = self.loan(loan).place();

            if let Some(unnamed) = self.unnamed_within(place.storage(), place.projections()) {
                copied.insert(unnamed);
            }
        }
    }

    fn unnamed_of(&self, storage: MirStorageId) -> Option<LoanId> {
        self.unnamed
            .iter()
            .copied()
            .find(|loan| self.loan(*loan).place().storage() == storage)
    }

    /// Leaves out what the body copied from parts that its declaration doesn't name, when code that gets a value of this
    /// type can't change anything through a shared borrow. The set is what such a value holds or leads to.
    pub(super) fn leave_out_unchanged(&self, ty: TypeId, loans: &mut DenseSet<LoanId>) {
        if !self.unnamed.is_empty() && !(self.rules.changes_shared)(ty) {
            self.unnamed.iter().for_each(|loan| loans.remove(*loan));
        }
    }

    /// Whether the body's declaration names parts of an input.
    pub(in crate::flow) fn names_parts(&self, input: MirStorageId) -> bool {
        self.parts.body.iter().any(|part| part.storage == input)
    }

    /// Returns the parts of an input in which the body's declaration lets it change something, from the storage of the
    /// input on, with the steps from there when that is only something in some of the elements.
    pub(in crate::flow) fn written_parts(
        &self,
        input: MirStorageId,
    ) -> impl Iterator<Item = (&[MirProjection], &[PlacedStep])> {
        self.parts.written(input)
    }

    /// Returns the ways to the elements in a static in which the body's declaration lets it change something, with the steps
    /// from the sequence that has them.
    pub(in crate::flow) fn written_elements(
        &self,
        storage: MirStorageId,
    ) -> impl Iterator<Item = (&[MirProjection], &[PlacedStep])> {
        self.rules
            .body_statics
            .iter()
            .filter(move |named| named.storage == storage && named.borrow.is_none())
            .map(|named| (&*named.path.way, &*named.path.selected))
    }

    /// Whether a place has some elements of a sequence in which the body can change only some.
    pub(in crate::flow) fn writes_beside(&self, place: &MirPlace) -> bool {
        let has_elements = |part: &[MirProjection]| {
            lies_within(place.projections(), part)
                && place.projections()[part.len()..]
                    .iter()
                    .any(|projection| selects_elements(projection.kind()))
        };

        self.parts
            .written(place.storage())
            .chain(self.written_elements(place.storage()))
            .any(|(part, selected)| !selected.is_empty() && has_elements(part))
            && !self
                .parts
                .fully_written(place.storage())
                .any(|part| lies_within(place.projections(), part))
    }

    /// Returns the steps from the place of a loan to what it borrows, when it is what the result of a call can keep.
    pub(in crate::flow) fn selected_by_call(&self, loan: LoanId) -> &[PlacedStep] {
        let LoanOrigin::Borrow(operation) = self.loan(loan).origin() else {
            return self.selected_in_taken(loan);
        };

        self.parts
            .calls
            .iter()
            .filter(|((call, _), _)| *call == operation)
            .flat_map(|(_, parts)| parts)
            .find(|part| part.loan == Some(loan))
            .map_or(&[], |part| &part.selected)
    }

    /// Returns whether the body can change what a loan of an input borrows, when the body's declaration names parts of
    /// the input.
    pub(in crate::flow) fn changes_part(&self, id: LoanId) -> Option<bool> {
        let loan = self.loan(id);
        let place = loan.place();

        if !self.names_parts_of_value(place.storage()) {
            return self.parts.of_body_loan(id, loan.origin()).map(|(_, written)| written);
        }

        // The loan of a part stands for what the references in it lead to, not for the part itself.
        let is_written = self.parts.fully_written(place.storage()).any(|part| {
            let part = match part.split_last() {
                Some((last, before)) if *last.kind() == MirProjectionKind::Dereference => before,
                _ => part,
            };

            lies_within(place.projections(), part)
        });

        Some(is_written)
    }
}

/// Whether a place lies within another place of the same storage. Any two elements count as the same, because the
/// projections don't tell them apart.
pub(super) fn lies_within(place: &[MirProjection], around: &[MirProjection]) -> bool {
    let is_element = |kind: &MirProjectionKind| {
        matches!(
            kind,
            MirProjectionKind::Index(_) | MirProjectionKind::ElementFromStart(_) | MirProjectionKind::ElementFromEnd(_)
        )
    };

    // An element of a range is an element of the whole.
    let steps = |projections| {
        <[MirProjection]>::iter(projections)
            .map(MirProjection::kind)
            .filter(|kind| !matches!(kind, MirProjectionKind::Slice { .. }))
    };

    let mut place = steps(place);

    steps(around).all(|around| {
        place
            .next()
            .is_some_and(|step| step == around || is_element(step) && is_element(around))
    })
}

/// Returns the projections that select the same as some steps, up to the first step that has no projection. `index` gives
/// the projection to the element at an index, when an operand of the body has the value of the index.
pub(super) fn selected_projections(
    steps: &[PlacedStep],
    index: impl Fn(&ElementBound) -> Option<MirProjectionKind>,
) -> impl Iterator<Item = MirProjection> {
    steps.iter().map_while(move |step| match step {
        PlacedStep::Element { index: bound, sequence, element } => {
            index(bound).map(|index| MirProjection::new(index, *sequence, *element))
        }
        PlacedStep::Range { .. } => None,
        PlacedStep::Part(projection) => Some(projection.clone()),
    })
}

/// Returns the borrow value that lowering stores in each temporary that it stores exactly once, as a whole.
pub(super) fn stored_borrows(unit: &MirUnit) -> HashMap<MirStorageId, Option<MirValueId>> {
    let mut stored = HashMap::new();

    for operation in unit.operations() {
        let MirOperationKind::Store { destination, value, .. } = operation.kind() else {
            continue;
        };

        let is_temporary = unit
            .storage(destination.storage())
            .is_some_and(|storage| *storage.kind() == MirStorageKind::Temporary);

        if !is_temporary {
            continue;
        }

        let value = match value {
            MirOperand::Value(value) if destination.projections().is_empty() => Some(*value),
            _ => None,
        };

        stored
            .entry(destination.storage())
            .and_modify(|stored| *stored = None)
            .or_insert(value);
    }

    stored
}

/// Returns the storage of the body's input at a position, with its type.
pub(super) fn input_storage(unit: &MirUnit, position: u32) -> (MirStorageId, TypeId) {
    unit.storages_with_ids()
        .find(|(_, storage)| {
            matches!(
                *storage.kind(),
                MirStorageKind::Parameter(at) | MirStorageKind::BorrowedParameter(at) if at == position
            )
        })
        .map(|(id, storage)| (id, storage.ty()))
        .expect("lowering places only the parts of inputs that the body has storage for")
}

/// Finds the places of the body that calls get through their inputs.
pub(super) struct PassedPlaces<'body> {
    unit: &'body MirUnit,
    values: &'body SemanticValueStore,
    /// The place and the kind of each borrow operation's result.
    borrows: &'body HashMap<MirValueId, (BorrowKind, &'body MirPlace)>,
    /// The borrows that lowering keeps in temporaries.
    stored: HashMap<MirStorageId, Option<MirValueId>>,
}

impl<'body> PassedPlaces<'body> {
    pub(super) fn new(
        unit: &'body MirUnit,
        values: &'body SemanticValueStore,
        borrows: &'body HashMap<MirValueId, (BorrowKind, &'body MirPlace)>,
    ) -> Self {
        Self {
            unit,
            values,
            borrows,
            stored: stored_borrows(unit),
        }
    }

    /// Returns the projection to the element at an index that the declaration of a call names, when an operand of the body
    /// has the value of the index.
    pub(super) fn index_of(&self, call: &MirOperationKind, bound: &ElementBound) -> Option<MirProjectionKind> {
        let (position, way) = match bound {
            ElementBound::Literal(index) => return u32::try_from(*index).ok().map(MirProjectionKind::ElementFromStart),
            ElementBound::Input { position, way } => (*position, way),
            ElementBound::Unnamed => return None,
        };

        let argument = call.callable_input(position)?;

        if let Some((_, storage, mut projections, ty)) = self.lent_place(argument) {
            projections.extend(way.iter().cloned());

            let ty = projections.last().map_or(ty, MirProjection::result_type);

            return Some(MirProjectionKind::Index(MirOperand::Copy(MirPlace::new(
                storage,
                projections,
                ty,
            ))));
        }

        let is_borrow = || {
            let ty = self.unit.operand_type(argument).expect("an argument belongs to its body");

            matches!(self.values.type_data(ty), TypeData::Borrow { .. })
        };

        (way.is_empty() && !is_borrow()).then(|| MirProjectionKind::Index(argument.clone()))
    }

    /// Returns the place behind the borrow that an operand of a call is, as a storage and the projections into it, with the
    /// kind of the borrow and the type of the place, when the body can name it. For an operand that isn't a borrow, that is
    /// the place of the value.
    ///
    /// A borrow that lowering makes to pass a reference on, and keeps in a temporary until the call, stands for the place it
    /// borrows. A part lies there, not behind the temporary.
    pub(super) fn lent_place(
        &self,
        operand: &MirOperand,
    ) -> Option<(BorrowKind, MirStorageId, Vec<MirProjection>, TypeId)> {
        let borrowed = |value| {
            self.borrows.get(value).map(|(kind, place): &(BorrowKind, &MirPlace)| {
                (*kind, place.storage(), place.projections().to_vec(), place.ty())
            })
        };

        match operand {
            MirOperand::Value(value) => borrowed(value),
            MirOperand::Copy(place) | MirOperand::Move(place)
                if place.projections().is_empty()
                    && matches!(self.values.type_data(place.ty()), TypeData::Borrow { .. })
                    && self
                        .unit
                        .storage(place.storage())
                        .is_some_and(|storage| *storage.kind() == MirStorageKind::Temporary) =>
            {
                self.stored.get(&place.storage()).copied().flatten().as_ref().and_then(borrowed)
            }
            MirOperand::Copy(place) | MirOperand::Move(place) => match self.values.type_data(place.ty()) {
                TypeData::Borrow { kind, target } => {
                    let mut projections = place.projections().to_vec();

                    projections.push(MirProjection::new(MirProjectionKind::Dereference, place.ty(), *target));

                    Some((*kind, place.storage(), projections, *target))
                }
                _ => Some((BorrowKind::Mutable, place.storage(), place.projections().to_vec(), place.ty())),
            },
            _ => None,
        }
    }
}
