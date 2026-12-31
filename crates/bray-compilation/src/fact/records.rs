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

/// The number of a fact in the records of one snapshot.
///
/// A snapshot that is made from another one keeps the numbers of the facts that it reuses, so a shared cell stays valid.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) struct FactNumber(NonZeroU32);

impl FactNumber {
    fn at(index: usize) -> Self {
        let number = u32::try_from(index + 1).ok().and_then(NonZeroU32::new);

        Self(number.unwrap_or_else(|| panic!("the records of a snapshot have no number for fact {index}")))
    }

    fn index(self) -> usize {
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
    fn affect(self, record: &FactRecord) -> bool {
        record.dependencies.reads.iter().any(|read| match (self, read) {
            (Self::Product(changed), Read::Product(piece)) | (Self::Discovery(changed), Read::Discovery(piece)) => {
                changed.is_none_or(|changed| changed.contains(piece))
            }
            _ => false,
        })
    }
}

/// The dependency records of the facts that a snapshot has published. All of them hold with the inputs of the snapshot.
#[derive(Clone, Debug, Default)]
pub(super) struct FactRecords {
    numbers: HashMap<Arc<CompilationFactKey>, FactNumber, ContentHashBuilder>,
    /// The record of each number, none for the facts that an update invalidated.
    records: Vec<Option<Arc<FactRecord>>>,
    unused: Vec<FactNumber>,
    /// The number of facts that the updates of this chain of snapshots have dropped.
    dropped: usize,
}

impl FactRecords {
    /// Records what the value of a fact depends on, in place of what an earlier value depended on.
    pub(super) fn insert(&mut self, record: Arc<FactRecord>) -> FactNumber {
        let number = self.number_or_new(&record.key);

        self.records[number.index()] = Some(record);

        number
    }

    /// Returns the number of a fact that may still be in evaluation. A fact without a value never holds after an update.
    pub(super) fn reserve(&mut self, key: &Arc<CompilationFactKey>) -> FactNumber {
        let number = self.number_or_new(key);

        self.records[number.index()].get_or_insert_with(|| {
            Arc::new(FactRecord {
                key: Arc::clone(key),
                dependencies: RecordedDependencies::default(),
                is_published: false,
            })
        });

        number
    }

    /// Returns the number of a fact. A new one has no record yet.
    fn number_or_new(&mut self, key: &Arc<CompilationFactKey>) -> FactNumber {
        *self.numbers.entry(Arc::clone(key)).or_insert_with(|| {
            self.unused.pop().unwrap_or_else(|| {
                self.records.push(None);

                FactNumber::at(self.records.len() - 1)
            })
        })
    }

    pub(super) fn number(&self, key: &CompilationFactKey) -> Option<FactNumber> {
        self.numbers.get(key).copied()
    }

    /// Returns whether what the dropped facts left behind can outweigh the facts that still hold.
    ///
    /// A dropped fact can leave semantic values behind, and facts that only it needed. These stay valid, so no update
    /// drops them.
    pub(super) fn are_worn_out(&self) -> bool {
        self.dropped / DROPPED_PER_FACT > self.numbers.len()
    }

    pub(super) fn keys(&self) -> impl Iterator<Item = &CompilationFactKey> {
        self.records().map(|(_, record)| record.key.as_ref())
    }

    /// Splits the facts, which hold with the inputs `before`, into the ones that still hold with the inputs `after` and
    /// the keys of the ones that don't.
    ///
    /// `edits` name the sources that are parsed already. What has read only unchanged regions of them holds. The surface of
    /// such a source keeps its number when its content is still the same.
    pub(super) fn retained(
        &self,
        before: &CompilationInputs,
        after: &CompilationInputs,
        edits: &[SourceEdit],
    ) -> (Self, BTreeSet<CompilationFactKey>) {
        let numbers_match = before.has_same_identity_namespace(after);

        let kept = edits
            .iter()
            .filter(|edit| edit.changed.keeps_surface())
            .filter_map(|edit| self.number(&CompilationFactKey::SurfaceSyntax(edit.source)))
            .collect::<BTreeSet<_>>();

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

        let is_changed = |read: Read| match read {
            Read::Product(_) | Read::Discovery(_) => !numbers_match,
            Read::Syntax { source, first, last } => match edits_by_source.get(&source) {
                Some(changed) => !changed.keeps(first, last),
                None => has_changed(&CompilationInputKey::Source(source)),
            },
        };

        // The key of a fact can mean something else with new inputs.
        let is_outdated = |record: &FactRecord| {
            !record.is_published
                || (!numbers_match && !record.key.has_stable_snapshot_identity())
                || record.dependencies.fixed_inputs & changed_fixed_inputs != 0
                || record.dependencies.inputs.iter().any(has_changed)
                || record.dependencies.reads.iter().any(is_changed)
        };

        let mut retained = self.clone();
        let invalidated = retained.drop_outdated(is_outdated, |number| kept.contains(&number));

        // The update has already made the syntax of an edited source.
        for edit in edits {
            let surface = Arc::new(CompilationFactKey::SurfaceSyntax(edit.source));
            let has_surface = self.number(&surface).is_some();

            let syntax = retained.insert(FactRecord::published(
                Arc::new(CompilationFactKey::SourceUnitSyntax(edit.source)),
                RecordedDependencies::of_input(CompilationInputKey::Source(edit.source)),
            ));

            if has_surface {
                retained.insert(FactRecord::published(surface, RecordedDependencies::of_fact(syntax)));
            }
        }

        (retained, invalidated)
    }

    /// Drops the facts among the survivors of an update that have read a changed piece, with everything that depends on
    /// them, and returns their keys.
    pub(super) fn drop_readers(
        &mut self,
        changed: ChangedTables<'_>,
        is_survivor: impl Fn(&CompilationFactKey) -> bool,
    ) -> BTreeSet<CompilationFactKey> {
        let invalidated = self.drop_outdated(
            |record| changed.affect(record) && is_survivor(&record.key),
            |_| false,
        );

        // The tables come from nothing that reads them.
        assert!(
            !invalidated.iter().any(CompilationFactKey::is_table),
            "a table depends on its own pieces: {changed:?}"
        );

        invalidated
    }

    /// Drops the outdated facts with everything that depends on them, and returns their keys. A kept fact holds for the
    /// ones that depend on it, whatever happens to its own dependencies.
    fn drop_outdated(
        &mut self,
        is_outdated: impl Fn(&FactRecord) -> bool,
        is_kept: impl Fn(FactNumber) -> bool,
    ) -> BTreeSet<CompilationFactKey> {
        let mut pending = self
            .records()
            .filter(|(_, record)| is_outdated(record))
            .map(|(number, _)| number)
            .collect::<Vec<_>>();

        let mut invalidated = BTreeSet::new();

        if pending.is_empty() {
            return invalidated;
        }

        let dependents = self.dependents();

        while let Some(number) = pending.pop() {
            if is_kept(number) {
                continue;
            }

            // No retained fact depends on an invalidated one and no reused cell names it, so its number is free again.
            if let Some(record) = self.records[number.index()].take() {
                self.numbers.remove(&record.key);
                self.unused.push(number);

                // The snapshot before still has the record.
                invalidated.insert(record.key().clone());

                pending.extend_from_slice(&dependents[number.index()]);
            }
        }

        self.dropped += invalidated.len();

        invalidated
    }

    #[cfg(test)]
    pub(super) fn dependencies(&self, key: &CompilationFactKey) -> Option<Box<[CompilationFactKey]>> {
        let record = self.record(*self.numbers.get(key)?)?;

        let mut keys = record
            .dependencies
            .facts
            .iter()
            .filter_map(|fact| self.record(fact))
            .map(|record| record.key().clone())
            .chain(record.dependencies.frozen_facts().cloned())
            .collect::<Box<[_]>>();

        keys.sort_unstable();

        Some(keys)
    }

    #[cfg(test)]
    pub(super) fn input_dependencies(&self, key: &CompilationFactKey) -> Option<Box<[CompilationInputKey]>> {
        let record = self.record(*self.numbers.get(key)?)?;

        let fixed = CompilationInputKey::FIXED
            .iter()
            .filter(|input| input.fixed_bit().is_some_and(|bit| record.dependencies.fixed_inputs & bit != 0));

        let inputs = record.dependencies.inputs.iter().chain(fixed).cloned().collect::<BTreeSet<_>>();

        Some(inputs.into_iter().collect())
    }

    #[cfg(test)]
    fn record(&self, number: FactNumber) -> Option<&FactRecord> {
        self.records.get(number.index())?.as_deref()
    }

    fn records(&self) -> impl Iterator<Item = (FactNumber, &FactRecord)> {
        self.records
            .iter()
            .enumerate()
            .filter_map(|(index, record)| record.as_deref().map(|record| (FactNumber::at(index), record)))
    }

    fn dependents(&self) -> Vec<Vec<FactNumber>> {
        let mut dependents = vec![Vec::new(); self.records.len()];

        for (number, record) in self.records() {
            let frozen = record.dependencies.frozen_facts().map(|fact| {
                self.number(fact)
                    .unwrap_or_else(|| panic!("fact {:?}: completed dependency {fact:?} has no record", record.key))
            });

            for fact in record.dependencies.facts.iter().chain(frozen) {
                dependents[fact.index()].push(number);
            }
        }

        dependents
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
    fn a_new_fact_takes_over_the_number_of_an_invalidated_one() {
        let mut inputs = CompilationInputs::default();
        let source = CompilationInputKey::Source(SourceId::new(0));

        inputs.insert(source.clone(), "text");

        let mut records = FactRecords::default();

        let kept = insert(&mut records, CompilationFactKey::SyntaxTree, RecordedDependencies::default());

        let outdated = insert(
            &mut records,
            CompilationFactKey::CheckDiagnostics,
            RecordedDependencies::of_input(source),
        );

        let (mut updated, invalidated) = records.retained(&inputs, &CompilationInputs::default(), &[]);

        assert_eq!(invalidated, BTreeSet::from([CompilationFactKey::CheckDiagnostics]));
        assert_eq!(updated.number(&CompilationFactKey::CheckDiagnostics), None);
        assert_eq!(updated.number(&CompilationFactKey::SyntaxTree), Some(kept));

        let new = insert(
            &mut updated,
            CompilationFactKey::DeclarationTable,
            RecordedDependencies::default(),
        );

        assert_eq!(new, outdated);
        assert_eq!(records.number(&CompilationFactKey::CheckDiagnostics), Some(outdated));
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

        let (_, invalidated) = records.retained(&inputs, &inputs, &[]);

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
            RecordedDependencies::of_input(input),
        );

        insert(
            &mut records,
            CompilationFactKey::SyntaxTree,
            RecordedDependencies::of_fact(syntax),
        );

        let surface = insert(
            &mut records,
            CompilationFactKey::SurfaceSyntax(source),
            RecordedDependencies::of_fact(syntax),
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

        let (updated, invalidated) = records.retained(&before, &after, &[SourceEdit { source, changed }]);

        // The update replaces the syntax of the source, so its record is there again.
        assert!(updated.number(&CompilationFactKey::SourceUnitSyntax(source)).is_some());

        invalidated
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

        let (updated, invalidated) = records.retained(&before, &after, &[]);

        assert_eq!(invalidated, BTreeSet::from([frozen, CompilationFactKey::CheckDiagnostics]));
        assert!(updated.number(&CompilationFactKey::SemanticDiagnostics).is_some());
    }

    fn insert(records: &mut FactRecords, key: CompilationFactKey, dependencies: RecordedDependencies) -> FactNumber {
        records.insert(FactRecord::published(Arc::new(key), dependencies))
    }
}
