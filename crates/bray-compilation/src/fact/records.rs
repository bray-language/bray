use hashbrown::HashMap;
use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU32;
use std::sync::Arc;

use bray_base::ContentHashBuilder;
use bray_declarations::ChangedPieces;
use bray_source::SourceId;
use bray_syntax::ChangedRegions;

use super::task::RecordedDependencies;
use super::{CompilationFactKey, CompilationInputKey, CompilationInputs, Read};

/// How many facts a chain of snapshots can drop for each one that it holds, before a snapshot starts without results.
///
/// A larger number keeps more leftovers. A smaller one computes the facts that still hold again more often.
const DROPPED_PER_FACT: usize = 16;

/// How many facts a chain of snapshots shares for each one that it has dropped or computed since it began to share them,
/// before a snapshot arranges them again.
///
/// Every number gives the same facts. A larger one arranges them more often. A smaller one keeps more dropped results
/// in memory, and makes each update copy more.
const SHARED_PER_CHANGE: usize = 8;

/// The number of a fact in the records of one snapshot.
///
/// A snapshot that is made from another one keeps the numbers of the facts that it reuses, so a shared cell stays valid.
/// No other fact in a chain of snapshots gets the number of a dropped one.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) struct FactNumber(NonZeroU32);

impl FactNumber {
    fn at(index: usize) -> Self {
        let number = u32::try_from(index + 1).ok().and_then(NonZeroU32::new);

        Self(number.unwrap_or_else(|| panic!("the records of a snapshot have no number for fact {index}")))
    }

    const fn index(self) -> usize {
        self.0.get() as usize - 1
    }
}

/// Everything that the published value of a fact depends on.
#[derive(Debug)]
pub(super) struct FactRecord {
    key: Arc<CompilationFactKey>,
    dependencies: RecordedDependencies,
    is_published: bool,
}

impl FactRecord {
    pub(super) fn published(key: Arc<CompilationFactKey>, dependencies: RecordedDependencies) -> Arc<Self> {
        Arc::new(Self { key, dependencies, is_published: true })
    }

    #[cfg(test)]
    pub(super) fn key(&self) -> &CompilationFactKey {
        &self.key
    }
}

/// A source whose text an update replaces.
#[derive(Debug)]
pub(crate) struct SourceEdit {
    pub(crate) source: SourceId,
    pub(crate) changed: ChangedRegions,
}

/// The pieces of the tables of one kind that an update changes. Without a list, the new pieces have nothing to do with
/// the ones before.
#[derive(Clone, Copy, Debug)]
pub(crate) enum ChangedTables<'pieces> {
    Product(Option<&'pieces ChangedPieces>),
    Discovery(Option<&'pieces ChangedPieces>),
}

impl ChangedTables<'_> {
    fn affect(self, read: &Read) -> bool {
        match (self, read) {
            (Self::Product(changed), Read::Product(piece)) | (Self::Discovery(changed), Read::Discovery(piece)) => {
                changed.is_none_or(|changed| changed.contains(*piece))
            }
            _ => false,
        }
    }
}

/// Which facts of the snapshots before hold in a snapshot.
#[derive(Clone, Debug, Default)]
pub(crate) struct Survivors {
    dropped: Arc<FactSet>,
    /// The number of facts that the snapshots before have recorded. The snapshot gives higher numbers to its own.
    recorded: usize,
    /// Whether the snapshot arranges what it shares with the ones before again.
    are_rearranged: bool,
}

impl Survivors {
    pub(crate) fn hold(&self, fact: FactNumber) -> bool {
        // A snapshot before this one can still publish results, and these are unknown here.
        fact.index() < self.recorded && !self.dropped.contains(fact)
    }

    pub(super) fn are_rearranged(&self) -> bool {
        self.are_rearranged
    }
}

/// A set of facts, with one bit for each number.
#[derive(Clone, Debug, Default)]
struct FactSet {
    bits: Vec<u64>,
    len: usize,
}

impl FactSet {
    fn insert(&mut self, fact: FactNumber) -> bool {
        let (word, bit) = Self::place(fact);

        if self.bits.len() <= word {
            self.bits.resize(word + 1, 0);
        }

        let is_new = self.bits[word] & bit == 0;

        self.bits[word] |= bit;
        self.len += usize::from(is_new);

        is_new
    }

    fn contains(&self, fact: FactNumber) -> bool {
        let (word, bit) = Self::place(fact);

        self.bits.get(word).is_some_and(|bits| bits & bit != 0)
    }

    const fn place(fact: FactNumber) -> (usize, u64) {
        (fact.index() / 64, 1 << (fact.index() % 64))
    }
}

/// The dependency records of the facts that a snapshot has published. All of them hold with the inputs of the snapshot.
///
/// Most facts survive an update, so the snapshots of a chain share the records of many, and each one adds what is new.
#[derive(Clone, Debug, Default)]
pub(super) struct FactRecords {
    shared: Arc<SharedRecords>,
    /// The records of the facts that are not shared, in the order of their numbers.
    recent: Vec<Arc<FactRecord>>,
    recent_numbers: HashMap<Arc<CompilationFactKey>, FactNumber, ContentHashBuilder>,
    survivors: Survivors,
}

/// The records that the snapshots of a chain share. An update that drops one of them only marks its number.
#[derive(Debug, Default)]
struct SharedRecords {
    numbers: HashMap<Arc<CompilationFactKey>, FactNumber, ContentHashBuilder>,
    /// The record of each number, none for the facts that had been dropped before.
    records: Vec<Option<Arc<FactRecord>>>,
    /// The number of facts that had been dropped before.
    dropped: usize,
    index: RecordIndex,
}

/// The dependencies of many facts, arranged to find the facts that depend on something.
#[derive(Debug, Default)]
struct RecordIndex {
    /// Each fact with one that depends on it, in the order of the first.
    dependents: Vec<(FactNumber, FactNumber)>,
    /// What the facts have read from each source.
    syntax: BTreeMap<SourceId, Vec<(Read, FactNumber)>>,
    /// What the facts have read from the tables.
    pieces: Vec<(Read, FactNumber)>,
    inputs: Vec<(CompilationInputKey, FactNumber)>,
}

impl RecordIndex {
    fn dependents(&self, fact: FactNumber) -> impl Iterator<Item = FactNumber> {
        let first = self.dependents.partition_point(|(dependency, _)| *dependency < fact);

        self.dependents[first..]
            .iter()
            .take_while(move |(dependency, _)| *dependency == fact)
            .map(|(_, dependent)| *dependent)
    }
}

impl FactRecords {
    /// Records what the value of a fact depends on, in place of what an earlier value depended on. Returns whether the
    /// fact had no value before.
    pub(super) fn insert(&mut self, record: Arc<FactRecord>) -> (FactNumber, bool) {
        let Some(number) = self.number(&record.key) else {
            return (self.add(record), true);
        };

        // A shared fact is only computed again when its result was released. Its record holds for the new result too.
        let Some(place) = number.index().checked_sub(self.shared.records.len()) else {
            return (number, false);
        };

        let before = std::mem::replace(&mut self.recent[place], record);

        (number, !before.is_published)
    }

    /// Returns the number of a fact that may still be in evaluation. A fact without a value never holds after an update.
    pub(super) fn reserve(&mut self, key: &Arc<CompilationFactKey>) -> FactNumber {
        self.number(key).unwrap_or_else(|| {
            self.add(Arc::new(FactRecord {
                key: Arc::clone(key),
                dependencies: RecordedDependencies::default(),
                is_published: false,
            }))
        })
    }

    fn add(&mut self, record: Arc<FactRecord>) -> FactNumber {
        let number = FactNumber::at(self.recorded());

        self.recent_numbers.insert(Arc::clone(&record.key), number);
        self.recent.push(record);

        number
    }

    pub(super) fn number(&self, key: &CompilationFactKey) -> Option<FactNumber> {
        self.recent_numbers
            .get(key)
            .or_else(|| self.shared.numbers.get(key).filter(|number| !self.is_dropped(**number)))
            .copied()
    }

    /// Returns the facts of the snapshots before that hold in this one.
    pub(super) fn survivors(&self) -> &Survivors {
        &self.survivors
    }

    /// Returns whether what the dropped facts left behind can outweigh the facts that still hold.
    ///
    /// A dropped fact can leave semantic values behind, and facts that only it needed. These stay valid, so no update
    /// drops them.
    pub(super) fn are_worn_out(&self) -> bool {
        let dropped = self.survivors.dropped.len;

        dropped / DROPPED_PER_FACT > self.recorded() - dropped
    }

    /// Returns the facts that hold, by their numbers.
    pub(super) fn keys(&self) -> impl Iterator<Item = (FactNumber, &CompilationFactKey)> {
        self.records().map(|(number, record)| (number, record.key.as_ref()))
    }

    /// Returns the facts, which hold with the inputs `before`, without the ones that don't hold with the inputs `after`.
    ///
    /// `edits` name the sources that are parsed already. What has read only unchanged regions of them holds. The surface of
    /// such a source keeps its number when its content is still the same.
    pub(super) fn updated(&self, before: &CompilationInputs, after: &CompilationInputs, edits: &[SourceEdit]) -> Self {
        let mut updated = self.clone();

        updated.survivors.recorded = self.recorded();

        updated.survivors.are_rearranged = self.recent.len() + self.survivors.dropped.len - self.shared.dropped
            > self.shared.numbers.len() / SHARED_PER_CHANGE;

        if updated.survivors.are_rearranged {
            updated.rearrange();
        }

        let kept = edits
            .iter()
            .filter(|edit| edit.changed.keeps_surface())
            .filter_map(|edit| self.number(&CompilationFactKey::SurfaceSyntax(edit.source)))
            .collect::<BTreeSet<_>>();

        updated.drop_facts(updated.outdated(before, after, edits), |number| kept.contains(&number));

        // The update has already made the syntax of an edited source.
        for edit in edits {
            let surface = CompilationFactKey::SurfaceSyntax(edit.source);

            let has_new_surface = self.number(&surface).is_some() && updated.number(&surface).is_none();

            let new = std::iter::once(CompilationFactKey::SourceUnitSyntax(edit.source))
                .chain(has_new_surface.then_some(surface));

            for key in new {
                updated.insert(FactRecord::published(
                    Arc::new(key),
                    RecordedDependencies::of_input(CompilationInputKey::Source(edit.source)),
                ));
            }
        }

        updated
    }

    /// Returns the facts that have read something that differs between two sets of inputs.
    fn outdated(&self, before: &CompilationInputs, after: &CompilationInputs, edits: &[SourceEdit]) -> Vec<FactNumber> {
        let numbers_match = before.has_same_identity_namespace(after);

        // What read an input that has no known value may not hold.
        let has_changed =
            |input: &CompilationInputKey| before.get(input).is_none() || before.get(input) != after.get(input);

        let changed_fixed_inputs = CompilationInputKey::FIXED
            .iter()
            .filter(|input| has_changed(input))
            .filter_map(CompilationInputKey::fixed_bit)
            .fold(0, |changed, bit| changed | bit);

        let edits_by_source = edits
            .iter()
            .map(|edit| (edit.source, &edit.changed))
            .collect::<BTreeMap<_, _>>();

        let is_changed = |read: &Read| match *read {
            Read::Product(_) | Read::Discovery(_) => !numbers_match,
            Read::Syntax { source, first, last } => match edits_by_source.get(&source) {
                Some(changed) => !changed.keeps(first, last),
                None => has_changed(&CompilationInputKey::Source(source)),
            },
        };

        let is_outdated = |record: &FactRecord| {
            let dependencies = &record.dependencies;

            !record.is_published
                // The key of a fact can mean something else with new inputs.
                || (!numbers_match && !record.key.has_stable_snapshot_identity())
                || dependencies.fixed_inputs & changed_fixed_inputs != 0
                || dependencies.inputs.iter().any(has_changed)
                || dependencies.reads.iter().any(|read| is_changed(&read))
        };

        let shared = self.shared.records.len();

        // The records of a new arrangement can have facts without a value among them.
        if !numbers_match || changed_fixed_inputs != 0 || self.survivors.are_rearranged {
            return self.selected(0, is_outdated).collect();
        }

        // The shared records are many, so what they depend on is looked up.
        let index = &self.shared.index;

        let reads = index
            .syntax
            .iter()
            .filter(|(source, _)| has_changed(&CompilationInputKey::Source(**source)))
            .flat_map(|(_, reads)| reads)
            .filter(|(read, _)| is_changed(read))
            .map(|(_, fact)| *fact);

        let inputs = index
            .inputs
            .iter()
            .filter(|(input, _)| has_changed(input))
            .map(|(_, fact)| *fact);

        reads.chain(inputs).chain(self.selected(shared, is_outdated)).collect()
    }

    /// Drops the survivors of an update that have read a changed piece, with everything that depends on them.
    pub(super) fn drop_readers(&mut self, changed: ChangedTables<'_>) {
        let shared = self
            .shared
            .index
            .pieces
            .iter()
            .filter(|(read, _)| changed.affect(read))
            .map(|(_, fact)| *fact);

        let recent = self.selected(self.shared.records.len(), |record| {
            record.dependencies.reads.iter().any(|read| changed.affect(&read))
        });

        let readers = shared.chain(recent).filter(|fact| self.survivors.hold(*fact)).collect();
        let dropped = self.drop_facts(readers, |_| false);

        // The tables come from nothing that reads them.
        assert!(
            !dropped.iter().any(|record| record.key.is_table()),
            "a table depends on its own pieces: {changed:?}"
        );
    }

    /// Returns the facts with a selected record, from the number at `first` on.
    fn selected(&self, first: usize, is_selected: impl Fn(&FactRecord) -> bool) -> impl Iterator<Item = FactNumber> {
        self.records_from(first)
            .filter(move |(_, record)| is_selected(record))
            .map(|(number, _)| number)
    }

    /// Drops facts with everything that depends on them, and returns their records. A kept fact holds for the ones that
    /// depend on it, whatever happens to its own dependencies.
    fn drop_facts(
        &mut self,
        mut pending: Vec<FactNumber>,
        is_kept: impl Fn(FactNumber) -> bool,
    ) -> Vec<Arc<FactRecord>> {
        if pending.is_empty() {
            return Vec::new();
        }

        let recent = self.index(self.shared.records.len());
        let all_dropped = Arc::make_mut(&mut self.survivors.dropped);
        let mut dropped = Vec::new();

        while let Some(number) = pending.pop() {
            if is_kept(number) || !all_dropped.insert(number) {
                continue;
            }

            let record = match self.shared.records.get(number.index()) {
                Some(record) => record.as_ref().expect("only a fact that holds is dropped"),
                None => {
                    let record = &self.recent[number.index() - self.shared.records.len()];

                    self.recent_numbers.remove(&record.key);

                    record
                }
            };

            dropped.push(Arc::clone(record));

            pending.extend(self.shared.index.dependents(number));
            pending.extend(recent.dependents(number));
        }

        dropped
    }

    /// Makes all facts that hold the ones that the next snapshots share.
    fn rearrange(&mut self) {
        let mut records = vec![None; self.recorded()];
        let mut numbers = HashMap::default();

        for (number, record) in self.records() {
            records[number.index()] = Some(Arc::clone(record));
            numbers.insert(Arc::clone(&record.key), number);
        }

        self.shared = Arc::new(SharedRecords {
            numbers,
            records,
            dropped: self.survivors.dropped.len,
            index: self.index(0),
        });

        self.recent = Vec::new();
        self.recent_numbers = HashMap::default();
    }

    #[cfg(test)]
    pub(super) fn dependencies(&self, key: &CompilationFactKey) -> Option<Box<[CompilationFactKey]>> {
        let record = self.record(self.number(key)?);

        let mut keys = record
            .dependencies
            .facts
            .iter()
            .map(|fact| self.record(fact).key().clone())
            .chain(record.dependencies.frozen_facts().cloned())
            .collect::<Box<[_]>>();

        keys.sort_unstable();

        Some(keys)
    }

    #[cfg(test)]
    pub(super) fn input_dependencies(&self, key: &CompilationFactKey) -> Option<Box<[CompilationInputKey]>> {
        let record = self.record(self.number(key)?);

        let fixed = CompilationInputKey::FIXED
            .iter()
            .filter(|input| input.fixed_bit().is_some_and(|bit| record.dependencies.fixed_inputs & bit != 0));

        let inputs = record.dependencies.inputs.iter().chain(fixed).cloned().collect::<BTreeSet<_>>();

        Some(inputs.into_iter().collect())
    }

    /// Returns how many facts the chain of snapshots has recorded, with the ones that it dropped.
    fn recorded(&self) -> usize {
        self.shared.records.len() + self.recent.len()
    }

    #[cfg(test)]
    fn record(&self, fact: FactNumber) -> &FactRecord {
        match self.shared.records.get(fact.index()) {
            Some(record) => record.as_ref().expect("a fact that holds has a record"),
            None => &self.recent[fact.index() - self.shared.records.len()],
        }
    }

    fn is_dropped(&self, fact: FactNumber) -> bool {
        self.survivors.dropped.contains(fact)
    }

    fn records(&self) -> impl Iterator<Item = (FactNumber, &Arc<FactRecord>)> {
        self.records_from(0)
    }

    /// Returns the facts that hold, from the number at `first` on.
    fn records_from(&self, first: usize) -> impl Iterator<Item = (FactNumber, &Arc<FactRecord>)> {
        let shared = self.shared.records.get(first..).unwrap_or_default().iter().map(Option::as_ref);

        let recent = self
            .recent
            .get(first.saturating_sub(self.shared.records.len())..)
            .unwrap_or_default();

        (first..)
            .zip(shared.chain(recent.iter().map(Some)))
            .filter_map(|(index, record)| Some((FactNumber::at(index), record?)))
            .filter(|(number, _)| !self.is_dropped(*number))
    }

    /// Arranges the dependencies of the facts that hold, from the number at `first` on.
    fn index(&self, first: usize) -> RecordIndex {
        let mut index = RecordIndex::default();

        for (number, record) in self.records_from(first) {
            let recorded = &record.dependencies;

            let frozen = recorded.frozen_facts().map(|fact| {
                self.number(fact)
                    .unwrap_or_else(|| panic!("fact {:?}: completed dependency {fact:?} has no record", record.key))
            });

            index
                .dependents
                .extend(recorded.facts.iter().chain(frozen).map(|fact| (fact, number)));

            for read in recorded.reads.iter() {
                let reads = match read {
                    Read::Syntax { source, .. } => index.syntax.entry(source).or_default(),
                    Read::Product(_) | Read::Discovery(_) => &mut index.pieces,
                };

                reads.push((read, number));
            }

            // The index outlives the records of one snapshot.
            index.inputs.extend(recorded.inputs.iter().map(|input| (input.clone(), number)));
        }

        index.dependents.sort_unstable();

        index
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::sync::Arc;

    use bray_source::SourceId;
    use bray_syntax::ChangedRegions;

    use super::{FactNumber, FactRecord, FactRecords, SourceEdit};
    use crate::fact::task::RecordedDependencies;
    use crate::fact::{CompilationFactKey, CompilationInputKey, CompilationInputs};

    #[test]
    fn no_new_fact_takes_over_the_number_of_a_dropped_one() {
        let source = CompilationInputKey::Source(SourceId::new(0));
        let mut records = FactRecords::default();
        let kept = insert(&mut records, CompilationFactKey::SyntaxTree, RecordedDependencies::default());
        let mut numbers = BTreeSet::from([kept]);

        // Updates that rearrange the records and updates that don't follow each other.
        for text in 0..40_u32 {
            let [before, after] = [text, text + 1].map(|text| {
                let mut inputs = CompilationInputs::default();

                inputs.insert(source.clone(), &text);

                inputs
            });

            let outdated = insert(
                &mut records,
                CompilationFactKey::CheckDiagnostics,
                RecordedDependencies::of_input(source.clone()),
            );

            assert!(numbers.insert(outdated), "{outdated:?} belonged to another fact");

            let updated = records.updated(&before, &after, &[]);

            assert_eq!(
                dropped(&records, &updated),
                BTreeSet::from([CompilationFactKey::CheckDiagnostics])
            );

            assert_eq!(updated.number(&CompilationFactKey::CheckDiagnostics), None);
            assert_eq!(updated.number(&CompilationFactKey::SyntaxTree), Some(kept));
            assert_eq!(records.number(&CompilationFactKey::CheckDiagnostics), Some(outdated));

            records = updated;
        }
    }

    #[test]
    fn many_facts_are_shared_until_enough_of_them_change() {
        let inputs = CompilationInputs::default();
        let mut records = FactRecords::default();

        let shared = (0..1_000)
            .map(|source| {
                insert(
                    &mut records,
                    CompilationFactKey::SurfaceSyntax(SourceId::new(source)),
                    RecordedDependencies::default(),
                )
            })
            .collect::<Vec<_>>();

        let mut records = records.updated(&inputs, &inputs, &[]);
        let mut arrangements = 0;

        assert!(records.survivors().are_rearranged());

        // Every fact gets a dependent in turn, which the next update drops again.
        for (source, fact) in shared.iter().enumerate() {
            let unpublished = records.reserve(&Arc::new(CompilationFactKey::SyntaxTree));

            insert(
                &mut records,
                CompilationFactKey::CheckDiagnostics,
                RecordedDependencies::of_fact(unpublished),
            );

            let kept = insert(
                &mut records,
                CompilationFactKey::SourceUnitSyntax(SourceId::new(u32::try_from(source).expect("few sources"))),
                RecordedDependencies::of_fact(*fact),
            );

            let updated = records.updated(&inputs, &inputs, &[]);

            assert_eq!(
                dropped(&records, &updated),
                BTreeSet::from([
                    CompilationFactKey::SyntaxTree,
                    CompilationFactKey::CheckDiagnostics
                ])
            );

            assert!(updated.survivors().hold(*fact) && updated.survivors().hold(kept));

            arrangements += usize::from(updated.survivors().are_rearranged());
            records = updated;
        }

        assert!((1..100).contains(&arrangements), "{arrangements}");
        assert_eq!(records.keys().count(), 2_000);
    }

    #[test]
    fn a_fact_that_depends_on_an_unpublished_one_does_not_hold_after_an_update() {
        let mut records = FactRecords::default();
        let unpublished = records.reserve(&Arc::new(CompilationFactKey::SyntaxTree));

        insert(
            &mut records,
            CompilationFactKey::CheckDiagnostics,
            RecordedDependencies::of_fact(unpublished),
        );

        let inputs = CompilationInputs::default();

        let invalidated = dropped(&records, &records.updated(&inputs, &inputs, &[]));

        assert_eq!(
            invalidated,
            BTreeSet::from([
                CompilationFactKey::SyntaxTree,
                CompilationFactKey::CheckDiagnostics
            ])
        );
    }

    #[test]
    fn a_kept_surface_shields_its_dependents_from_an_edit() {
        assert_eq!(
            invalidated_by_edit(true),
            BTreeSet::from([
                CompilationFactKey::SourceUnitSyntax(SourceId::new(0)),
                CompilationFactKey::SyntaxTree,
            ])
        );
    }

    #[test]
    fn a_changed_surface_invalidates_its_dependents() {
        assert_eq!(
            invalidated_by_edit(false),
            BTreeSet::from([
                CompilationFactKey::SourceUnitSyntax(SourceId::new(0)),
                CompilationFactKey::SurfaceSyntax(SourceId::new(0)),
                CompilationFactKey::SyntaxTree,
                CompilationFactKey::DeclarationTable,
            ])
        );
    }

    /// Edits a source that the syntax tree reads whole and the declaration table through its surface.
    fn invalidated_by_edit(keeps_surface: bool) -> BTreeSet<CompilationFactKey> {
        let source = SourceId::new(0);
        let input = CompilationInputKey::Source(source);

        let [before, after] = ["before", "after"].map(|text| {
            let mut inputs = CompilationInputs::default();

            inputs.insert(input.clone(), text);

            inputs
        });

        let mut records = FactRecords::default();

        let syntax = insert(
            &mut records,
            CompilationFactKey::SourceUnitSyntax(source),
            RecordedDependencies::of_input(input.clone()),
        );

        insert(
            &mut records,
            CompilationFactKey::SyntaxTree,
            RecordedDependencies::of_fact(syntax),
        );

        let surface = insert(
            &mut records,
            CompilationFactKey::SurfaceSyntax(source),
            RecordedDependencies::of_input(input),
        );

        insert(
            &mut records,
            CompilationFactKey::DeclarationTable,
            RecordedDependencies::of_fact(surface),
        );

        let mut changed = ChangedRegions::default();

        if !keeps_surface {
            changed.insert(0);
        }

        let updated = records.updated(&before, &after, &[SourceEdit { source, changed }]);

        // The update replaces the syntax of the source, so its record is there again.
        assert!(updated.number(&CompilationFactKey::SourceUnitSyntax(source)).is_some());

        dropped(&records, &updated)
    }

    #[test]
    fn a_fact_holds_until_one_of_its_fixed_inputs_or_frozen_facts_changes() {
        let [before, after] = [0_u8, 1].map(|target| {
            let mut inputs = CompilationInputs::default();

            inputs.insert(CompilationInputKey::ProductKind, &0_u8);
            inputs.insert(CompilationInputKey::SelectedTarget, &target);

            inputs
        });

        let frozen = CompilationFactKey::SymbolGraph;

        let of_frozen_fact = RecordedDependencies {
            frozen_facts: frozen.frozen_bit().expect("the fact is frozen"),
            ..RecordedDependencies::default()
        };

        let mut records = FactRecords::default();

        insert(
            &mut records,
            frozen.clone(),
            RecordedDependencies::of_input(CompilationInputKey::SelectedTarget),
        );

        insert(&mut records, CompilationFactKey::CheckDiagnostics, of_frozen_fact);

        insert(
            &mut records,
            CompilationFactKey::SemanticDiagnostics,
            RecordedDependencies::of_input(CompilationInputKey::ProductKind),
        );

        let updated = records.updated(&before, &after, &[]);

        assert_eq!(
            dropped(&records, &updated),
            BTreeSet::from([frozen, CompilationFactKey::CheckDiagnostics])
        );

        assert!(updated.number(&CompilationFactKey::SemanticDiagnostics).is_some());
    }

    /// Returns the facts of the previous records that don't hold after an update.
    fn dropped(previous: &FactRecords, updated: &FactRecords) -> BTreeSet<CompilationFactKey> {
        previous
            .keys()
            .filter(|(fact, _)| !updated.survivors().hold(*fact))
            .map(|(_, key)| key.clone())
            .collect()
    }

    fn insert(records: &mut FactRecords, key: CompilationFactKey, dependencies: RecordedDependencies) -> FactNumber {
        records.insert(FactRecord::published(Arc::new(key), dependencies)).0
    }
}
