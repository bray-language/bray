use hashbrown::HashMap;
use std::collections::BTreeSet;
use std::num::NonZeroU32;
use std::sync::Arc;

use bray_base::ContentHashBuilder;
use bray_source::SourceId;

use super::task::RecordedDependencies;
use super::{CompilationFactKey, CompilationInputKey, CompilationInputs};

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
    /// The recorded surface and bodies whose content is the same as before.
    pub(crate) kept: Vec<CompilationFactKey>,
}

impl SourceEdit {
    pub(crate) fn keeps_surface(&self) -> bool {
        self.kept.contains(&CompilationFactKey::SurfaceSyntax(self.source))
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
    /// `edits` name the sources that are parsed already. The surface or a body of such a source keeps its number when its
    /// content is still the same, so what depends on nothing else of the source holds too.
    pub(super) fn retained(
        &self,
        before: &CompilationInputs,
        after: &CompilationInputs,
        identity_namespace_matches: bool,
        edits: &[SourceEdit],
    ) -> (Self, BTreeSet<CompilationFactKey>) {
        let kept = edits
            .iter()
            .flat_map(|edit| &edit.kept)
            .filter_map(|key| self.number(key))
            .collect::<BTreeSet<_>>();

        let dependents = self.dependents();
        let mut is_invalid = vec![false; self.records.len()];

        // What read an input that has no known value may not hold.
        let has_changed =
            |input: &CompilationInputKey| before.get(input).is_none() || before.get(input) != after.get(input);

        let changed_fixed_inputs = CompilationInputKey::FIXED
            .iter()
            .filter(|input| has_changed(input))
            .filter_map(CompilationInputKey::fixed_bit)
            .fold(0, |changed, bit| changed | bit);

        // The key of a fact can mean something else with new inputs.
        let is_outdated = |record: &FactRecord| {
            !record.is_published
                || (!identity_namespace_matches && !record.key.has_stable_snapshot_identity())
                || record.dependencies.fixed_inputs & changed_fixed_inputs != 0
                || record.dependencies.inputs.iter().any(has_changed)
        };

        let mut pending = self
            .records()
            .filter(|(_, record)| is_outdated(record))
            .map(|(number, _)| number)
            .collect::<Vec<_>>();

        while let Some(number) = pending.pop() {
            if !kept.contains(&number) && !std::mem::replace(&mut is_invalid[number.index()], true) {
                pending.extend_from_slice(&dependents[number.index()]);
            }
        }

        let mut retained = self.clone();
        let mut invalidated = BTreeSet::new();

        for (index, _) in is_invalid.iter().enumerate().filter(|(_, is_invalid)| **is_invalid) {
            // No retained fact depends on an invalidated one and no reused cell names it, so its number is free again.
            if let Some(record) = retained.records[index].take() {
                retained.numbers.remove(&record.key);
                retained.unused.push(FactNumber::at(index));

                // The snapshot before still has the record.
                invalidated.insert(record.key().clone());
            }
        }

        retained.dropped += invalidated.len();

        for edit in edits {
            retained.insert_edit(edit);
        }

        (retained, invalidated)
    }

    /// Records the syntax that the update has already made for an edited source.
    fn insert_edit(&mut self, edit: &SourceEdit) {
        let syntax = self.insert(FactRecord::published(
            Arc::new(CompilationFactKey::SourceUnitSyntax(edit.source)),
            RecordedDependencies::of_input(CompilationInputKey::Source(edit.source)),
        ));

        for key in &edit.kept {
            // The record owns its key.
            let key = Arc::new(key.clone());

            self.insert(FactRecord::published(key, RecordedDependencies::of_fact(syntax)));
        }
    }

    #[cfg(test)]
    pub(super) fn dependencies(&self, key: &CompilationFactKey) -> Option<Box<[CompilationFactKey]>> {
        let record = self.record(*self.numbers.get(key)?)?;

        let mut keys = record
            .dependencies
            .facts
            .iter()
            .filter_map(|fact| self.record(*fact))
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

            for fact in record.dependencies.facts.iter().copied().chain(frozen) {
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

        let (mut updated, invalidated) = records.retained(&inputs, &CompilationInputs::default(), true, &[]);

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

        let (_, invalidated) = records.retained(&inputs, &inputs, true, &[]);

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

        let kept = keeps_surface
            .then_some(CompilationFactKey::SurfaceSyntax(source))
            .into_iter()
            .collect();

        let (updated, invalidated) = records.retained(&before, &after, true, &[SourceEdit { source, kept }]);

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

        let (updated, invalidated) = records.retained(&before, &after, true, &[]);

        assert_eq!(invalidated, BTreeSet::from([frozen, CompilationFactKey::CheckDiagnostics]));
        assert!(updated.number(&CompilationFactKey::SemanticDiagnostics).is_some());
    }

    fn insert(records: &mut FactRecords, key: CompilationFactKey, dependencies: RecordedDependencies) -> FactNumber {
        records.insert(FactRecord::published(Arc::new(key), dependencies))
    }
}
