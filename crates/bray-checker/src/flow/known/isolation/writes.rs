use bray_ir::{MirFieldReference, MirProjection, MirProjectionKind, MirStorageKind};
use bray_symbols::{AccessPathStep, SymbolOrdinal, TypeData};

use super::storage::{Isolations, NamedStorage, WayBack};
use crate::ExecutionCondition;
use crate::execution_guarantees::parts::{original, overlay, part_of};
use crate::flow::dataflow::BodyLocation;
use crate::flow::loans::is_behind_reference;
use crate::flow::parts::typed_component;
use crate::flow::promises::ChangedPlace;
use crate::flow::writes::WriteSet;

impl Isolations<'_, '_> {
    /// Whether a change of a place stays in the body's own storage and in the parts of the inputs that its declaration lets
    /// it change.
    ///
    /// Terms don't tell a reference from its target. So the place that holds a reference and what the reference leads to
    /// each have their own way, and the declaration has to allow both when both can change.
    pub(in crate::flow::known) fn stays_in_written_parts(
        &self,
        permitted: &WriteSet,
        location: BodyLocation,
        changed: &ChangedPlace,
    ) -> bool {
        self.finds_in_written_parts(permitted, location, changed).unwrap_or(false)
    }

    /// Answers `stays_in_written_parts`, or nothing when no term names the place.
    fn finds_in_written_parts(
        &self,
        permitted: &WriteSet,
        location: BodyLocation,
        changed: &ChangedPlace,
    ) -> Option<bool> {
        let loans = self.loans();
        let given = self.type_of(&changed.given);

        // No term names what a raw pointer leads to.
        if loans.is_raw_pointer(given) {
            return None;
        }

        let ty = match changed.path.last() {
            Some(last) => last.result_type(),
            None => self.target_type(given)?,
        };

        let leads_on = changed.reaches_further && loans.carries_borrows(ty);
        let is_local = self.lies_in_local_storage(changed);

        if is_local && !leads_on {
            return Some(true);
        }

        let is_step = |projection: &MirProjection| *projection.kind() != MirProjectionKind::Dereference;

        let (last, way) = match changed.path.split_last() {
            Some((last, way)) if is_step(last) => (Some(last), way),
            _ => (None, &*changed.path),
        };

        let mut name = self.target_name(changed.at, &changed.given);
        let mut held = self.premises.terms.observed_at(changed.at, &changed.given);

        for projection in way {
            // The term of a reference stands for its target.
            if is_step(projection) {
                let part = typed_component(projection.kind())?;

                name = part_of(&name, part);
                held = part_of(&held, part);
            } else if loans.is_raw_pointer(projection.source_type()) {
                return None;
            }
        }

        let is_written = |place: &NamedStorage| {
            if loans.names_parts(place.storage) {
                loans.changes_way(place.storage, &place.steps)
            } else {
                self.input_position(place.storage)
                    .is_some_and(|position| permitted.includes(position))
            }
        };

        let mut place = self.way_from(
            &name,
            match last {
                Some(_) => WayBack::default(),
                None => WayBack::to_holder(ty),
            },
        )?;

        place.steps.extend(last.map(|last| step(last.kind())));

        let is_own = is_local || !place.is_behind() && self.input_position(place.storage).is_some();

        if !is_own && !is_written(&place) {
            return Some(false);
        }

        if !leads_on {
            return Some(true);
        }

        // What the place leads to has to lie where it lay at the start.
        let part = match last {
            Some(last) => Some(typed_component(last.kind())?),
            None => None,
        };

        let contents_of = |whole: &ExecutionCondition| part.map_or_else(|| whole.clone(), |part| part_of(whole, part));
        let is_reference = matches!(self.premises.constants.type_data(ty), TypeData::Borrow { .. });

        let reached = match last {
            None if is_reference => self.way_from(&name, WayBack::default())?,
            Some(_) if is_reference => {
                place.steps.push(AccessPathStep::Target);

                place
            }
            _ => place,
        };

        let contents = contents_of(&name);

        let is_original =
            reached.is_shared || !contents.contains_unknown() && contents == contents_of(&original(&name));

        Some(
            is_original
                && (reached.is_shared || self.names_changes(&contents_of(&held)))
                && self.shows_borrows(location, ty)
                && is_written(&reached),
        )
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
    fn lies_in_local_storage(&self, changed: &ChangedPlace) -> bool {
        if is_behind_reference(&changed.path) {
            return false;
        }

        let reached = self.names.reached_at(changed.at, &changed.given);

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

/// Returns the step to a part. One that no clause can name counts as an element.
fn step(kind: &MirProjectionKind) -> AccessPathStep {
    match kind {
        MirProjectionKind::Field(MirFieldReference::Struct(field)) => AccessPathStep::Field(*field),
        MirProjectionKind::TupleField(position) => AccessPathStep::TupleElement(SymbolOrdinal::new(*position)),
        MirProjectionKind::OwnedTarget => AccessPathStep::Target,
        _ => AccessPathStep::Element,
    }
}
