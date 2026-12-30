use bray_ir::{MirFieldReference, MirProjectionKind, MirStorageKind};
use bray_symbols::{AccessPathStep, SymbolOrdinal};

use super::storage::{Isolations, NamedStorage, WayBack};
use crate::ExecutionCondition;
use crate::execution_guarantees::parts::{original, part_of};
use crate::flow::dataflow::BodyLocation;
use crate::flow::loans::is_behind_reference;
use crate::flow::parts::typed_component;
use crate::flow::promises::ChangedPlace;

impl Isolations<'_, '_> {
    /// Whether a change of a place stays in the body's own storage and in the parts of the inputs that its declaration lets
    /// it change.
    pub(in crate::flow::known) fn stays_in_written_parts(
        &self,
        location: BodyLocation,
        changed: &ChangedPlace,
    ) -> bool {
        self.leads_to_own_storage(changed)
            || self.changed_place(location, changed).is_some_and(|place| {
                let is_own = !place.is_behind() && self.input_position(place.storage).is_some();

                is_own || self.loans().changes_way(place.storage, &place.steps)
            })
    }

    /// Whether a changed place lies in storage that the body makes itself, without a reference on the way.
    fn leads_to_own_storage(&self, changed: &ChangedPlace) -> bool {
        let loans = self.loans();

        let leads_on = self
            .target_type(self.type_of(&changed.given))
            .is_none_or(|target| loans.carries_borrows(target));

        let reached = self.names.reached_at(changed.at, &changed.given);

        !leads_on
            && !reached.is_empty()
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

    /// Returns the way to a changed place from storage of the body, where an input is as it was when the body started.
    fn changed_place(&self, location: BodyLocation, changed: &ChangedPlace) -> Option<NamedStorage> {
        let loans = self.loans();
        let given = self.type_of(&changed.given);

        // No term names what a raw pointer leads to.
        if loans.is_raw_pointer(given) {
            return None;
        }

        let is_step = |kind: &MirProjectionKind| !matches!(kind, MirProjectionKind::Dereference);

        let (last, way) = match changed.path.split_last() {
            Some((last, way)) if is_step(last.kind()) => (Some(last), way),
            _ => (None, &*changed.path),
        };

        let mut name = self.target_name(changed.at, &changed.given);

        for projection in way {
            // The term of a reference stands for its target.
            if is_step(projection.kind()) {
                name = part_of(&name, typed_component(projection.kind())?);
            } else if loans.is_raw_pointer(projection.source_type()) {
                return None;
            }
        }

        let ty = match changed.path.last() {
            Some(last) => last.result_type(),
            None => self.target_type(given)?,
        };

        let way = match last {
            Some(_) => WayBack::default(),
            None => WayBack::to_holder(ty),
        };

        let mut place = self.way_from(&name, way)?;

        // Whoever changes the place can also change what it leads to, so it has to lead where it led at the start.
        if loans.carries_borrows(ty) {
            let part = match last {
                Some(last) => Some(typed_component(last.kind())?),
                None => None,
            };

            let contents_of =
                |whole: &ExecutionCondition| part.map_or_else(|| whole.clone(), |part| part_of(whole, part));

            let contents = contents_of(&name);

            let is_original =
                place.is_shared || !contents.contains_unknown() && contents == contents_of(&original(&name));

            if !is_original || !self.shows_borrows(location, ty) {
                return None;
            }
        }

        place.steps.extend(last.map(|last| step(last.kind())));

        Some(place)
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
