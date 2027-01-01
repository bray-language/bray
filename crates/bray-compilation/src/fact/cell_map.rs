use hashbrown::HashMap;
use std::hash::Hash;
use std::sync::{Arc, Mutex, MutexGuard};

use bray_base::ContentHashBuilder;

#[cfg(test)]
use super::CompilationFactKey;
use super::{FactCell, FactQueryError, Survivors, SynchronizationComponent};

/// The facts of one kind in one snapshot.
///
/// A snapshot keeps the facts that it computes, because dropping one makes a later phase compute it again. The exceptions
/// are large facts that no later phase needs, see [`FactCellMap::release`].
///
/// Most facts survive an update, so the snapshots of a chain share a map of cells without a lock around it.
#[derive(Debug)]
pub(crate) struct FactCellMap<K, V> {
    shared: Arc<Cells<K, V>>,
    /// Which facts in the shared map hold here.
    survivors: Survivors,
    /// The cells of all other facts.
    recent: Mutex<Cells<K, V>>,
}

// Keys contain the names and owners of what they identify, so comparing two of them takes long.
type Cells<K, V> = HashMap<K, FactCell<V>, ContentHashBuilder>;

impl<K, V> FactCellMap<K, V>
where
    K: Eq + Hash,
{
    pub(crate) fn new() -> Self {
        Self {
            shared: Arc::default(),
            survivors: Survivors::default(),
            recent: Mutex::default(),
        }
    }

    /// Returns the cell of a key, which shares its storage with the one in the map.
    pub(crate) fn cell(&self, key: K) -> FactCell<V> {
        match self.shared_cell(&key) {
            Some(cell) => cell.clone(),
            None => self.recent().entry(key).or_default().clone(),
        }
    }

    fn shared_cell(&self, key: &K) -> Option<&FactCell<V>> {
        self.shared.get(key).filter(|cell| cell.is_survivor(&self.survivors))
    }

    fn recent(&self) -> MutexGuard<'_, Cells<K, V>> {
        self.recent.lock().unwrap_or_else(|_| {
            panic!(
                "query runtime SynchronizationPoisoned contract failed: component={:?}",
                SynchronizationComponent::CellMap
            )
        })
    }

    /// Lets go of the result for a key. A later request computes the same result again. A result that snapshots share
    /// stays, because the others may need it.
    pub(crate) fn release(&self, key: &K) {
        let released = self.recent().remove(key);

        // The map is unlocked again here, and freeing a large result takes long.
        drop(released);
    }

    /// Returns the map of the next snapshot, which shares the storage of the facts that are still valid.
    pub(crate) fn updated(&self, survivors: &Survivors) -> Self
    where
        K: Clone,
    {
        let surviving = |cells: &Cells<K, V>| {
            cells
                .iter()
                .filter(|(_, cell)| cell.is_survivor(survivors))
                .map(|(key, cell)| (key.clone(), cell.clone()))
                .collect::<Cells<K, V>>()
        };

        let recent = surviving(&self.recent());

        let (shared, recent) = if survivors.are_rearranged() {
            let mut shared = surviving(&self.shared);

            shared.extend(recent);

            (Arc::new(shared), Cells::default())
        } else {
            (Arc::clone(&self.shared), recent)
        };

        Self {
            shared,
            survivors: survivors.clone(),
            recent: Mutex::new(recent),
        }
    }

    #[cfg(test)]
    pub(crate) fn compare(
        &self,
        other: &Self,
        semantic_key: impl Fn(&K) -> CompilationFactKey,
        different: &mut Vec<String>,
    ) where
        K: Clone,
        V: std::fmt::Debug + PartialEq,
    {
        for (key, cell) in self.cells() {
            if let Some(other) = other.existing_cell(&key) {
                cell.compare(&other, &semantic_key(&key), different);
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn keys(&self) -> Vec<K>
    where
        K: Clone,
    {
        self.cells().into_iter().map(|(key, _)| key).collect()
    }

    /// Returns the cells of this snapshot.
    #[cfg(test)]
    fn cells(&self) -> Vec<(K, FactCell<V>)>
    where
        K: Clone,
    {
        let shared = self.shared.iter().filter(|(_, cell)| cell.is_survivor(&self.survivors));

        shared
            .chain(self.recent().iter())
            .map(|(key, cell)| (key.clone(), cell.clone()))
            .collect()
    }

    fn existing_cell(&self, key: &K) -> Option<FactCell<V>> {
        self.shared_cell(key).cloned().or_else(|| self.recent().get(key).cloned())
    }

    /// Returns whether the result for a key is available without computing it. It can become available at any time, so
    /// no result may depend on the answer.
    pub(crate) fn is_published(&self, key: &K) -> Result<bool, FactQueryError> {
        Ok(self.existing_cell(key).is_some_and(|cell| cell.get().is_some()))
    }

    #[cfg(test)]
    pub(crate) fn shares_cell_with(&self, other: &Self, key: &K) -> bool {
        self.existing_cell(key)
            .zip(other.existing_cell(key))
            .is_some_and(|(left, right)| left.shares_storage_with(&right))
    }
}

#[cfg(test)]
mod tests {
    use super::FactCellMap;
    use crate::WorkerBudget;
    use crate::fact::{CancellationToken, CompilationFactKey, CompilationInputKey, CompilationInputs, FactRuntime};

    #[test]
    fn every_fact_of_a_large_program_is_computed_once() {
        // Far more facts of one kind than a small package has.
        const FACTS: u32 = 20_000;

        let map = FactCellMap::new();
        let runtime = FactRuntime::default();
        let cancellation = CancellationToken::new();
        let mut computed = 0;

        // Each phase of a compilation asks for the facts of the whole program again.
        for _ in 0..3 {
            for key in 0..FACTS {
                let cell = map.cell(key);

                let value = cell
                    .get_or_compute(&runtime, CompilationFactKey::SyntaxTree, &cancellation, || {
                        computed += 1;

                        Ok(key)
                    })
                    .unwrap_or_else(|error| panic!("fact must publish: {error:?}"));

                assert_eq!(*value, key);
            }
        }

        assert_eq!(computed, FACTS);
    }

    #[test]
    fn a_released_fact_is_computed_again_for_the_next_request() {
        let map = FactCellMap::new();
        let runtime = FactRuntime::default();
        let cancellation = CancellationToken::new();
        let mut computed = 0;

        for (request, computations) in [(1, 1), (2, 1), (3, 2)] {
            let cell = map.cell(0);

            let value = cell
                .get_or_compute(&runtime, CompilationFactKey::SyntaxTree, &cancellation, || {
                    computed += 1;

                    Ok("result")
                })
                .unwrap_or_else(|error| panic!("fact must publish: {error:?}"));

            assert_eq!((*value, computed), ("result", computations), "request {request}");

            if request == 2 {
                map.release(&0);

                // Whoever has the result keeps it.
                assert_eq!(cell.get(), Some(&"result"));
            }
        }
    }

    #[test]
    fn a_snapshot_shares_the_facts_that_hold_and_adds_its_own() {
        let cancellation = CancellationToken::new();

        let inputs = [
            CompilationInputKey::ProductKind,
            CompilationInputKey::SelectedTarget,
        ];

        let keys = [
            CompilationFactKey::SyntaxTree,
            CompilationFactKey::CheckDiagnostics,
        ];

        let mut runtime = FactRuntime::default();
        let mut map = FactCellMap::new();
        let mut expected = [None; 2];

        // Without an edit nothing changes. Edits of the first input drop the first fact, so it is computed again.
        for (edit, target) in [0, 0, 0, 1, 1, 2, 3].into_iter().enumerate() {
            let mut current = CompilationInputs::default();

            current.insert(CompilationInputKey::ProductKind, &target);
            current.insert(CompilationInputKey::SelectedTarget, &0);

            let previous = map;

            if edit == 0 {
                runtime.set_inputs(current);
                map = FactCellMap::new();
            } else {
                runtime = runtime.updated(WorkerBudget::serial(), current, None, &[]);
                map = previous.updated(runtime.survivors());
            }

            if edit > 0 && target > 0 && expected[0] != Some(target) {
                expected[0] = None;
            }

            for (index, key) in keys.iter().enumerate() {
                assert_eq!(
                    map.is_published(&index),
                    Ok(expected[index].is_some()),
                    "edit {edit}, fact {index}"
                );

                assert_eq!(previous.shares_cell_with(&map, &index), expected[index].is_some());

                let value = *map
                    .cell(index)
                    .get_or_compute(&runtime, key.clone(), &cancellation, || {
                        runtime.record_input(inputs[index].clone())?;

                        Ok(target)
                    })
                    .unwrap_or_else(|error| panic!("fact must publish: {error:?}"));

                assert_eq!(value, *expected[index].get_or_insert(target));
            }
        }
    }

    #[test]
    fn a_result_that_comes_after_the_update_is_not_shared() {
        let runtime = FactRuntime::default();
        let map = FactCellMap::new();
        let mut updated = runtime.updated(WorkerBudget::serial(), CompilationInputs::default(), None, &[]);

        map.cell(0)
            .get_or_compute(&runtime, CompilationFactKey::SyntaxTree, &CancellationToken::new(), || Ok(0))
            .unwrap_or_else(|error| panic!("fact must publish: {error:?}"));

        assert!(!map.shares_cell_with(&map.updated(updated.survivors()), &0));
    }
}
