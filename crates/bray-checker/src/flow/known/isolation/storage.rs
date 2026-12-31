use hashbrown::HashMap;
use std::cell::OnceCell;
use std::collections::BTreeSet;

use bray_bound_tree::StorageProjection;
use bray_ir::{MirBlockId, MirOperand, MirPlaceEffect, MirProjection, MirStorageId, MirStorageKind};
use bray_symbols::{AccessPathStep, BorrowKind, TypeData, TypeId};
use num_bigint::BigInt;

use crate::execution_guarantees::parts::overlay;
use crate::flow::apart::Selected;
use crate::flow::dataflow::BodyLocation;
use crate::flow::escapes::EntryPaths;
use crate::flow::known::find::BodyPremises;
use crate::flow::known::promises::integer;
use crate::flow::loans::{LoanId, LoanOrigin, Loans};
use crate::flow::parts::typed_component;
use crate::flow::terms::{BodyTerms, BodyValueName};
use crate::{ExecutionCondition, ExecutionConditionKind as K};

/// A place that an input of a call names, by the storage of the body that the way to it starts from.
pub(super) struct NamedStorage {
    pub(super) storage: MirStorageId,
    /// The steps from the storage to the place. One that selects elements says in `selected` which ones, and is always a
    /// range without bounds here. A part that no clause can name counts as elements.
    pub(super) steps: Vec<AccessPathStep>,
    /// What each step that selects elements selects, when terms can name it.
    pub(super) selected: Vec<Option<Selected>>,
    /// How many of the steps lead through the last reference or raw pointer. The steps after them stay in the storage there
    /// and in what it owns through boxes.
    pub(super) behind: usize,
    /// Whether the place is memory that a value owns through a box.
    pub(super) is_owned: bool,
    /// Whether the way leads through a shared borrow, so that nothing puts another value in the place.
    pub(super) is_shared: bool,
}

impl NamedStorage {
    /// Whether the place lies behind a reference or a raw pointer, and not in the storage itself.
    pub(super) const fn is_behind(&self) -> bool {
        self.behind > 0
    }

    /// Returns how many references and raw pointers the way leads through.
    pub(super) fn depth(&self) -> usize {
        self.steps.iter().filter(|step| **step == AccessPathStep::Target).count()
    }

    /// Goes on to some elements of the place.
    pub(super) fn select(&mut self, selected: Option<Selected>) {
        if self.steps.last() == Some(&SOME_ELEMENTS)
            && let Some(slice) = self.selected.last_mut()
            && let Some(range @ Selected::Range { .. }) = slice
        {
            // An element of a slice is an element of the whole sequence.
            *slice = range.within(selected);
        } else {
            self.steps.push(SOME_ELEMENTS);
            self.selected.push(selected);
        }
    }
}

/// The step to elements that `NamedStorage::selected` tells.
pub(super) const SOME_ELEMENTS: AccessPathStep = AccessPathStep::Range(None, None);

/// Decides whether storage is isolated from what a value reaches.
///
/// The loans of a value don't tell where else it may lead, because a value from a function that got no borrow has none.
/// So the storage itself needs a name in the body, and has to be storage that nothing without a loan can point into:
/// storage of the body, or what an exclusive borrow of an input leads to. Otherwise only the body's own declaration and
/// the calls that it makes can say it.
pub(in crate::flow::known) struct Isolations<'a, 'body> {
    pub(super) premises: &'a BodyPremises<'body>,
    /// The terms that name storage.
    pub(super) names: BodyTerms<'body>,
    /// The types of the parts that the body selects, by the type that has each part.
    parts: HashMap<(TypeId, StorageProjection), TypeId>,
    /// Whether an operation of the body can give it a reference to where a raw pointer leads.
    pub(super) gets_address_targets: OnceCell<bool>,
    /// The only paths that count, when not all of them do.
    pub(super) paths: Option<&'a EntryPaths>,
}

impl<'a, 'body> Isolations<'a, 'body> {
    pub(in crate::flow::known) fn new(premises: &'a BodyPremises<'body>, paths: Option<&'a EntryPaths>) -> Self {
        Self {
            premises,
            names: premises.terms.of_storage(premises.groups.types()),
            parts: selected_parts(premises),
            gets_address_targets: OnceCell::new(),
            paths,
        }
    }

    /// Whether control can get to a block on the paths that count.
    pub(super) fn is_reached(&self, block: MirBlockId) -> bool {
        !self.unreached().contains(&block)
    }

    /// Returns the blocks that the paths that matter don't get to.
    pub(super) fn unreached(&self) -> &BTreeSet<MirBlockId> {
        static NONE: BTreeSet<MirBlockId> = BTreeSet::new();

        self.paths.map_or(&NONE, |paths| &paths.unreached)
    }

    pub(super) const fn loans(&self) -> &'body Loans<'body> {
        self.premises.terms.loans()
    }

    /// Returns the terms that tell apart the places that references or raw pointers of a type lead to. An address is a
    /// value, and the terms of storage don't name what a copied value contains.
    pub(super) fn place_terms(&self, ty: TypeId) -> &BodyTerms<'body> {
        if self.loans().is_raw_pointer(ty) {
            self.premises.terms
        } else {
            &self.names
        }
    }

    /// Returns the term that names the target of a reference. A raw pointer keeps its own term, because no term names what
    /// it leads to.
    pub(super) fn target_name(&self, location: BodyLocation, operand: &MirOperand) -> ExecutionCondition {
        self.target_term(location, operand, self.place_terms(self.type_of(operand)))
    }

    /// Returns the term of what a reference leads to, or of any other value itself.
    pub(super) fn target_term(
        &self,
        location: BodyLocation,
        operand: &MirOperand,
        terms: &BodyTerms<'body>,
    ) -> ExecutionCondition {
        let term = terms.observed_at(location, operand);

        if self.loans().is_raw_pointer(self.type_of(operand)) {
            term
        } else {
            // The term of a reference stands for its target.
            self.premises.sliced(&term, terms).unwrap_or(term)
        }
    }

    /// Returns the way to the target of an operand from the storage of the body where it starts, when `name` is the term
    /// that names the target.
    pub(super) fn named_storage(&self, operand: &MirOperand, name: &ExecutionCondition) -> Option<NamedStorage> {
        let way = if self.loans().is_raw_pointer(self.type_of(operand)) {
            WayBack::to_address()
        } else {
            WayBack::default()
        };

        self.way_from(name, way)
    }

    /// Returns the way to a place from the storage of the body where it starts, when `name` is the term that names the
    /// place and `way` has the steps after it.
    pub(super) fn way_from(&self, name: &ExecutionCondition, mut way: WayBack) -> Option<NamedStorage> {
        let mut name = overlay(name).0;

        loop {
            name = match name.kind() {
                K::Projection(part, whole) => {
                    let ty = self.part_type(*part, whole);
                    let leads_on = way.leads_on() || self.is_reference(ty, &way);

                    // The part still lies where it did, but what the body put there leads on from somewhere else.
                    if leads_on
                        && let Some((_, replaced)) = overlay(whole).1.iter().find(|(written, _)| written == part)
                    {
                        name = overlay(replaced).0;

                        continue;
                    }

                    self.step_back(*part, ty, &mut way);

                    if is_element(*part) && way.leads_on() && has_replaced_parts(whole) {
                        return None;
                    }

                    whole
                }
                K::Element(whole, index) => {
                    self.leave_reference_in(self.part_type(StorageProjection::AnyElement, whole), &mut way);

                    way.leave_elements(Some(Selected::One(index.clone())));

                    if way.leads_on() && has_replaced_parts(whole) {
                        return None;
                    }

                    whole
                }
                // A slice is where the elements themselves lie, also when they are references.
                K::Slice { sequence: whole, start, end } => {
                    way.leave_slice(&Selected::Range { start: start.clone(), end: end.clone() });

                    if way.leads_on() && has_replaced_parts(whole) {
                        return None;
                    }

                    whole
                }
                K::Constructed(whole, _) => whole,
                K::Updated { sequence, .. } if !way.leads_on() => sequence,
                K::BodyValue(BodyValueName::Entry(path), _) => {
                    let place = self.premises.facts.move_paths().place(self.premises.unit.unit(), *path);

                    if !place.projections().is_empty() {
                        return None;
                    }

                    let storage = place.storage();

                    self.leave_reference_in(Some(self.storage_type(storage)), &mut way);

                    return Some(way.from(storage));
                }
                _ => return None,
            };
        }
    }

    /// Whether the term of a value of a type stands for the target of a reference, with `way` as the steps after it. A
    /// value whose type the body doesn't show may be a reference.
    fn is_reference(&self, ty: Option<TypeId>, way: &WayBack) -> bool {
        ty.is_none_or(|ty| {
            matches!(self.premises.constants.type_data(ty), TypeData::Borrow { .. }) && !way.ends_at_holder(ty)
        })
    }

    /// Adds the step to the target of a value that is a reference.
    fn leave_reference_in(&self, ty: Option<TypeId>, way: &mut WayBack) {
        if self.is_reference(ty, way) {
            way.leave_reference(ty.is_some_and(|ty| {
                matches!(
                    self.premises.constants.type_data(ty),
                    TypeData::Borrow { kind: BorrowKind::Shared, .. }
                )
            }));
        }
    }

    /// Adds the steps to a part of a value, from the last one to the first one.
    fn step_back(&self, part: StorageProjection, ty: Option<TypeId>, way: &mut WayBack) {
        if !part.is_raw_place() {
            self.leave_reference_in(ty, way);
        }

        match part {
            StorageProjection::ProductField(field) => way.steps.push(AccessPathStep::Field(field)),
            StorageProjection::TupleElement(position) => way.steps.push(AccessPathStep::TupleElement(position)),
            StorageProjection::AddressTarget => way.leave_reference(false),
            StorageProjection::OwnedTarget => way.leave_box(),
            StorageProjection::ElementFromStart(position) => way.leave_elements(self.position(position.raw().into())),
            _ => way.leave_elements(None),
        }

        // The elements that a raw pointer addresses lie behind it too.
        if part.is_raw_place() && part != StorageProjection::AddressTarget {
            way.leave_reference(false);
        }
    }

    /// Returns the selection of the element at a position.
    pub(super) fn position(&self, position: u64) -> Option<Selected> {
        let (_, length) = self.premises.length?;

        Some(Selected::One(integer(length.ty, BigInt::from(position))))
    }

    /// Returns the type of a part of what a term stands for, when the body shows it.
    pub(super) fn part_type(&self, part: StorageProjection, whole: &ExecutionCondition) -> Option<TypeId> {
        let constants = self.premises.constants;

        let owner = self.premises.groups.types().type_of(whole).or_else(|| match whole.kind() {
            K::Projection(part, whole) => self.part_type(*part, whole),
            _ => None,
        })?;

        let owner = constants.unborrowed_type(owner);

        match constants.type_data(owner) {
            TypeData::OwnedIndirection { target, .. } if part == StorageProjection::OwnedTarget => Some(*target),
            _ => self.parts.get(&(owner, part)).copied(),
        }
    }

    pub(super) fn input_position(&self, storage: MirStorageId) -> Option<u32> {
        let storage = self
            .premises
            .unit
            .storage(storage)
            .expect("a named storage belongs to its body");

        match storage.kind() {
            MirStorageKind::Parameter(position) | MirStorageKind::BorrowedParameter(position) => Some(*position),
            _ => None,
        }
    }

    /// Returns the storage where the body keeps the input at a position. It has none for an input that it never uses.
    pub(super) fn input_storage(&self, position: u32) -> Option<MirStorageId> {
        self.premises
            .unit
            .storages_with_ids()
            .map(|(storage, _)| storage)
            .find(|storage| self.input_position(*storage) == Some(position))
    }

    pub(super) fn storage_type(&self, storage: MirStorageId) -> TypeId {
        self.premises
            .unit
            .storage(storage)
            .expect("a named storage belongs to its body")
            .ty()
    }

    pub(super) fn type_of(&self, operand: &MirOperand) -> TypeId {
        self.loans()
            .given_type(self.premises.unit, operand)
            .expect("an argument of a call belongs to its body")
    }

    /// Returns the type of what a reference or a raw pointer leads to.
    pub(super) fn target_type(&self, ty: TypeId) -> Option<TypeId> {
        match self.premises.constants.type_data(ty) {
            TypeData::Borrow { target, .. } => Some(*target),
            _ => (self.loans().rules.raw_pointer_target)(ty),
        }
    }
}

fn has_replaced_parts(value: &ExecutionCondition) -> bool {
    !overlay(value).1.is_empty() || matches!(value.kind(), K::Updated { .. })
}

/// Whether a part is one of many in a sequence, so that another name can stand for the same one.
const fn is_element(part: StorageProjection) -> bool {
    !matches!(
        part,
        StorageProjection::ProductField(_)
            | StorageProjection::TupleElement(_)
            | StorageProjection::ActiveUnionPayloadField { .. }
            | StorageProjection::NullableValue
            | StorageProjection::OwnedTarget
            | StorageProjection::UninitPayload
            | StorageProjection::AddressTarget
    )
}

/// The way from a place back to the storage of the body where it starts.
#[derive(Default)]
pub(super) struct WayBack {
    /// The steps so far, from the last one to the first one.
    steps: Vec<AccessPathStep>,
    /// What the steps to elements select, in the same order.
    selected: Vec<Option<Selected>>,
    /// How many of them come after the last reference or raw pointer on the way.
    within: Option<usize>,
    /// Whether one of those leads into a box.
    is_owned: bool,
    /// Whether a reference on the way is a shared borrow.
    is_shared: bool,
    /// The type of the reference that the place itself holds. The term of the place stands for its target, which the way
    /// doesn't lead to.
    held: Option<TypeId>,
    /// Whether the way goes on to what the references in the place lead to.
    reaches_further: bool,
}

impl WayBack {
    /// The way to a place and to everything that it leads to.
    pub(super) fn to_everything() -> Self {
        Self { reaches_further: true, ..Self::default() }
    }

    /// The way to what a raw pointer addresses.
    pub(super) fn to_address() -> Self {
        let mut way = Self::default();

        way.leave_reference(false);

        way
    }

    /// The way to a place that holds a value of a type.
    pub(super) fn to_holder(ty: TypeId) -> Self {
        Self { held: Some(ty), ..Self::default() }
    }

    fn ends_at_holder(&self, ty: TypeId) -> bool {
        self.steps.is_empty() && self.held == Some(ty)
    }

    /// Whether the way leads through a reference, a raw pointer or a box so far, or goes on through one after the place.
    fn leads_on(&self) -> bool {
        self.reaches_further || self.steps.contains(&AccessPathStep::Target)
    }

    fn leave_reference(&mut self, is_shared: bool) {
        self.is_shared |= is_shared;
        self.within.get_or_insert(self.steps.len());
        self.steps.push(AccessPathStep::Target);
    }

    fn leave_elements(&mut self, selected: Option<Selected>) {
        self.steps.push(SOME_ELEMENTS);
        self.selected.push(selected);
    }

    /// Leaves a slice for the sequence that it comes from.
    fn leave_slice(&mut self, slice: &Selected) {
        if self.steps.last() == Some(&SOME_ELEMENTS) {
            let selected = self.selected.last_mut().expect("each step to elements says what it selects");

            *selected = slice.within(selected.take());
        } else {
            self.leave_elements(Some(slice.clone()));
        }
    }

    fn leave_box(&mut self) {
        self.is_owned |= self.within.is_none();
        self.steps.push(AccessPathStep::Target);
    }

    pub(super) fn from(mut self, storage: MirStorageId) -> NamedStorage {
        self.steps.reverse();
        self.selected.reverse();

        NamedStorage {
            storage,
            behind: self.within.map_or(0, |within| self.steps.len() - within),
            steps: self.steps,
            selected: self.selected,
            is_owned: self.is_owned,
            is_shared: self.is_shared,
        }
    }
}

/// Returns the types of the parts that a body selects or that clauses name, by the type that has each part.
fn selected_parts(premises: &BodyPremises<'_>) -> HashMap<(TypeId, StorageProjection), TypeId> {
    let mut parts = HashMap::new();

    let mut add = |projection: &MirProjection| {
        if let Some(part) = typed_component(projection.kind()) {
            parts.insert((projection.source_type(), part), projection.result_type());
        }
    };

    premises.terms.loans().rules.named_projections().for_each(&mut add);

    let mut visit = |_: MirStorageId, projections: &[MirProjection], _: MirPlaceEffect| {
        projections.iter().for_each(&mut add);
    };

    for block in premises.facts.order() {
        let block = premises.block(*block);

        for operation in block.operations() {
            premises.operation(*operation).kind().for_each_place_effect(&mut visit);
        }

        block.terminator().kind().for_each_place_effect(&mut visit);
    }

    parts
}

/// Whether a loan was made from the reference that an input holds. The body keeps the input in `storage`, when it uses
/// it.
pub(super) fn leads_behind(loans: &Loans<'_>, loan: LoanId, storage: Option<MirStorageId>, position: u32) -> bool {
    let loan = loans.loan(loan);

    match loan.origin() {
        LoanOrigin::Lent(at) => at == position,
        LoanOrigin::Borrow(_) | LoanOrigin::Default(_) => Some(loan.place().storage()) == storage,
        LoanOrigin::Contents(_) | LoanOrigin::Pointer(_) | LoanOrigin::Static | LoanOrigin::Outside { .. } => false,
    }
}
