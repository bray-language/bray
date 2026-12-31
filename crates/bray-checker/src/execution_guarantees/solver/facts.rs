use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use hashbrown::{HashMap, HashSet};

use super::super::ExecutionCondition;
use super::graph::Graph;
use super::order::NameLevels;
use super::types::ValueTypes;

type Fact = (ExecutionCondition, bool);

/// What facts that share values say together, as far as something asked for it.
#[derive(Default)]
struct Group {
    contradicts: Option<bool>,
    answers: HashMap<ExecutionCondition, Option<bool>>,
}

/// A group that the states with the same facts share.
type SharedGroup = Arc<Mutex<Group>>;

/// The groups of one analysis. Most states only differ in a few of them.
#[derive(Default)]
pub(crate) struct FactGroups {
    types: Arc<ValueTypes>,
    names: Arc<NameLevels>,
    /// The number of each list of facts, by the number of the list without its last fact and by that fact. The empty list
    /// has the number zero.
    lists: Mutex<HashMap<(usize, usize), usize>>,
    /// Groups by the number of their facts.
    groups: Mutex<HashMap<usize, SharedGroup>>,
    /// Graphs by their first fact. One group mostly has a few facts more than the group that was asked before it, so its
    /// graph only learns those.
    graphs: Mutex<HashMap<usize, Graph>>,
    /// Keeps each condition in the lists, so that no other condition gets its address.
    conditions: Mutex<HashMap<usize, ExecutionCondition>>,
}

impl FactGroups {
    pub(crate) fn new(types: Arc<ValueTypes>) -> Self {
        Self { types, ..Self::default() }
    }

    pub(crate) fn types(&self) -> Arc<ValueTypes> {
        Arc::clone(&self.types)
    }

    /// Records that a body gives a name the result of a calculation, before anything asks about the name.
    pub(crate) fn name_result(&self, name: &ExecutionCondition, calculated: &ExecutionCondition) {
        self.names.add(name, calculated, &self.types);
    }

    /// Returns how many facts the graphs learned, which tells how the work of this analysis grows with a body.
    #[cfg(test)]
    pub(crate) fn learned_facts(&self) -> usize {
        self.graphs.lock().expect(POISONED).values().map(Graph::learned_facts).sum()
    }

    /// Returns how often the graphs calculated the range of an operation.
    #[cfg(test)]
    pub(crate) fn calculated_ranges(&self) -> usize {
        self.graphs.lock().expect(POISONED).values().map(Graph::calculated_ranges).sum()
    }

    /// Returns how often the graphs followed the links between a pair of sums.
    #[cfg(test)]
    pub(crate) fn compared_pairs(&self) -> usize {
        self.graphs.lock().expect(POISONED).values().map(Graph::compared_pairs).sum()
    }

    /// Returns the group of some facts. `numbers` has the numbers of the lists that are the start of `facts`, as far as
    /// something needed them, and gets the others.
    fn group(&self, facts: &[Fact], numbers: &mut Vec<usize>) -> SharedGroup {
        let mut number = numbers.last().copied().unwrap_or(0);

        if numbers.len() < facts.len() {
            let mut lists = self.lists.lock().expect(POISONED);
            let mut conditions = self.conditions.lock().expect(POISONED);

            for fact in &facts[numbers.len()..] {
                let next = lists.len() + 1;

                number = *lists.entry((number, fact_key(fact))).or_insert_with(|| {
                    conditions.entry(fact.0.address()).or_insert_with(|| fact.0.clone());

                    next
                });

                numbers.push(number);
            }
        }

        Arc::clone(self.groups.lock().expect(POISONED).entry(number).or_default())
    }

    /// Asks the graph of some facts.
    fn ask<T>(&self, facts: &[Fact], question: impl FnOnce(&mut Graph) -> T) -> T {
        let mut graphs = self.graphs.lock().expect(POISONED);

        let graph = graphs
            .entry(facts.first().map_or(0, fact_key))
            .or_insert_with(|| Graph::new(Arc::clone(&self.types), Arc::clone(&self.names)));

        graph.go_to(facts);

        question(graph)
    }
}

/// Tells facts apart while something keeps their conditions.
fn fact_key((condition, holds): &Fact) -> usize {
    condition.address() + usize::from(*holds)
}

const POISONED: &str = "no thread panics while it decides a condition";

/// Facts that share values with each other.
#[derive(Default)]
struct ConnectedFacts {
    /// The facts of the largest group that became a part of this one come first, so that its graph can go on.
    facts: Vec<Fact>,
    /// The number of the list that ends with each fact, as far as a question needed them.
    numbers: Mutex<Vec<usize>>,
    /// What the facts say together, once a question needed it.
    solved: OnceLock<SharedGroup>,
}

impl ConnectedFacts {
    fn solved(&self, cache: &FactGroups) -> MutexGuard<'_, Group> {
        self.solved
            .get_or_init(|| cache.group(&self.facts, &mut self.numbers.lock().expect(POISONED)))
            .lock()
            .expect(POISONED)
    }

    /// Removes and returns the facts after the first `count` ones.
    fn split_off(&mut self, count: usize) -> Vec<Fact> {
        self.numbers.get_mut().expect(POISONED).truncate(count);

        self.facts.split_off(count)
    }

    fn decide(&self, goal: &ExecutionCondition, cache: &FactGroups) -> Option<bool> {
        let mut group = self.solved(cache);

        if let Some(answer) = group.answers.get(goal) {
            return *answer;
        }

        let answer = cache.ask(&self.facts, |graph| graph.decide(goal));

        group.answers.insert(goal.clone(), answer);

        answer
    }

    fn contradicts(&self, cache: &FactGroups) -> bool {
        // A group without facts became a part of another one, or never had any.
        !self.facts.is_empty()
            && *self
                .solved(cache)
                .contradicts
                .get_or_insert_with(|| cache.ask(&self.facts, |graph| graph.contradicts()))
    }
}

/// A step of adding a fact, which can be taken back.
enum Step {
    /// A new fact got a group of its own.
    Seen(usize),
    /// A value got an owner.
    Owned(u64),
    /// A group with `count` facts got those of another one.
    Joined {
        kept: usize,
        count: usize,
        emptied: usize,
    },
    /// The new fact came to the others of its group, which said something together before.
    Added {
        group: usize,
        solved: OnceLock<SharedGroup>,
    },
}

/// The facts of one state. Facts without a common value say nothing about each other, so a question
/// only looks at the groups that it shares values with.
pub(crate) struct Facts {
    seen: HashSet<usize>,
    /// The first group has no facts and answers questions about other values.
    groups: Vec<ConnectedFacts>,
    /// The group that each group became a part of, or itself.
    parents: Vec<usize>,
    owners: HashMap<u64, usize>,
    /// Groups that a question combined.
    combined: Mutex<HashMap<Vec<usize>, Arc<ConnectedFacts>>>,
    steps: Vec<Step>,
}

impl Facts {
    pub(crate) fn new<'a>(facts: impl IntoIterator<Item = &'a Fact>) -> Self {
        let mut result = Self {
            seen: HashSet::new(),
            groups: vec![Default::default()],
            parents: vec![0],
            owners: HashMap::new(),
            combined: Mutex::default(),
            steps: Vec::new(),
        };

        for fact in facts {
            result.add(fact);
        }

        result
    }

    /// Adds a fact, which joins the groups that it shares values with. Returns whether it is new.
    pub(crate) fn add(&mut self, fact: &Fact) -> bool {
        // The groups keep the conditions, so no other condition gets their addresses.
        let key = fact_key(fact);

        if !self.seen.insert(key) {
            return false;
        }

        self.steps.push(Step::Seen(key));

        let mut group = self.groups.len();

        self.groups.push(Default::default());
        self.parents.push(group);

        for value in fact.0.values() {
            let Some(other) = self.owner(*value) else {
                self.owners.insert(*value, group);
                self.steps.push(Step::Owned(*value));

                continue;
            };

            if other == group {
                continue;
            }

            let (kept, emptied) = if self.groups[other].facts.len() < self.groups[group].facts.len() {
                (group, other)
            } else {
                (other, group)
            };

            let count = self.groups[kept].facts.len();
            let moved = self.groups[emptied].split_off(0);

            self.groups[kept].facts.extend(moved);
            self.parents[emptied] = kept;
            self.steps.push(Step::Joined { kept, count, emptied });

            group = kept;
        }

        let solved = std::mem::take(&mut self.groups[group].solved);

        self.groups[group].facts.push(fact.clone());
        self.steps.push(Step::Added { group, solved });

        self.combined.get_mut().expect(POISONED).clear();

        true
    }

    /// Returns a mark of what holds now, to go back to it later.
    pub(crate) const fn mark(&self) -> usize {
        self.steps.len()
    }

    /// Removes the facts that were added after a mark.
    pub(crate) fn undo(&mut self, mark: usize) {
        if self.steps.len() == mark {
            return;
        }

        while self.steps.len() > mark {
            match self.steps.pop().expect("the steps after a mark can be taken back") {
                Step::Added { group, solved } => {
                    let group = &mut self.groups[group];

                    group.split_off(group.facts.len() - 1);
                    group.solved = solved;
                }
                Step::Joined { kept, count, emptied } => {
                    self.groups[emptied].facts = self.groups[kept].split_off(count);
                    self.parents[emptied] = emptied;
                }
                Step::Owned(value) => {
                    self.owners.remove(&value);
                }
                Step::Seen(key) => {
                    self.seen.remove(&key);
                    self.groups.pop();
                    self.parents.pop();
                }
            }
        }

        self.combined.get_mut().expect(POISONED).clear();
    }

    /// Returns the group of a value. A group became a part of one with at least as many facts, so the way to it is short.
    fn owner(&self, value: u64) -> Option<usize> {
        let mut group = *self.owners.get(&value)?;

        while self.parents[group] != group {
            group = self.parents[group];
        }

        Some(group)
    }

    /// Asks the facts that share values with a question.
    fn ask<T>(&self, question: &ExecutionCondition, ask: impl FnOnce(&ConnectedFacts) -> T) -> T {
        let mut groups = question.values().iter().filter_map(|value| self.owner(*value));
        let first = groups.next().unwrap_or(0);

        if groups.clone().all(|group| group == first) {
            return ask(&self.groups[first]);
        }

        let mut groups = groups.chain([first]).collect::<Vec<_>>();

        groups.sort_unstable();
        groups.dedup();

        // The graph of the largest group only learns the facts of the others.
        groups.sort_by_key(|group| std::cmp::Reverse(self.groups[*group].facts.len()));

        let combined = Arc::clone(
            self.combined
                .lock()
                .expect(POISONED)
                .entry(groups)
                .or_insert_with_key(|groups| {
                    let facts = groups.iter().flat_map(|group| &self.groups[*group].facts).cloned().collect();

                    // The first group is the start of these facts.
                    let numbers = self.groups[groups[0]].numbers.lock().expect(POISONED).clone();

                    Arc::new(ConnectedFacts {
                        facts,
                        numbers: Mutex::new(numbers),
                        solved: OnceLock::new(),
                    })
                }),
        );

        ask(&combined)
    }

    pub(crate) fn decide(&self, goal: &ExecutionCondition, cache: &FactGroups) -> Option<bool> {
        // A fact answers a question about itself, unless nothing decides its unknown part.
        if !goal.contains_unknown()
            && let Some(holds) = [true, false]
                .into_iter()
                .find(|holds| self.seen.contains(&(goal.address() + usize::from(*holds))))
        {
            return Some(holds);
        }

        self.ask(goal, |facts| facts.decide(goal, cache))
    }

    /// Whether a condition holds. Where the facts contradict each other every condition does, because no execution gets
    /// there.
    pub(crate) fn prove(&self, goal: &ExecutionCondition, cache: &FactGroups) -> bool {
        self.decide(goal, cache) == Some(true) || self.contradict(cache)
    }

    /// Whether the facts contradict each other, so that no execution gets here.
    pub(crate) fn contradict(&self, cache: &FactGroups) -> bool {
        self.groups.iter().any(|group| group.contradicts(cache))
    }
}
