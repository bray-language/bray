//! Walks through the types of a value's parts, and finds types that contain ever larger versions of themselves.

use hashbrown::{HashMap, HashSet};

use super::{
    CallImplementation, ConstantTermData, GenericArgument, GenericSubstitutionId, SemanticReference, SemanticValue,
    SemanticValueStore, TypeData, TypeId,
};
use crate::NamedTypeSymbolId;

/// How often a type may contain a larger version of itself before it counts as endless. A trait implementation can
/// select the type of a part, so a type that grew a few times can still end.
const ENDLESS_REPETITIONS: usize = 256;

/// Visits a type and the types of its parts, each once and before the types of its own parts.
///
/// The caller says which parts a visited type has. The walk keeps its own list of what is left, so the call stack doesn't
/// limit how deep types nest.
///
/// A type can also contain a larger version of itself at every level, and the walk notices that and ends. Most such types,
/// such as a struct `Node<T>` that owns a `Node<(T,)>`, are already rejected where they are declared. The declaration
/// doesn't show it when only a constant grows, as in `Node<N + 1>`, or when a trait implementation selects the type of a
/// part.
pub struct TypeWalk<'values> {
    values: &'values SemanticValueStore,
    visited: HashSet<TypeId>,
    steps: Vec<Step>,
    pending: Vec<Step>,
    endless: bool,
}

#[derive(Clone, Copy)]
struct Step {
    ty: TypeId,
    /// The step whose type has this part.
    parent: Option<usize>,
    depth: usize,
}

impl<'values> TypeWalk<'values> {
    /// Starts a walk that visits `types`.
    pub fn new(values: &'values SemanticValueStore, types: impl IntoIterator<Item = TypeId>) -> Self {
        let mut walk = Self {
            values,
            visited: HashSet::new(),
            steps: Vec::new(),
            pending: Vec::new(),
            endless: false,
        };

        walk.add(types, None, 0);

        walk
    }

    /// Returns the next type, or nothing when the walk visited all of them or found an endless one.
    pub fn next_type(&mut self) -> Option<TypeId> {
        while let Some(step) = self.pending.pop() {
            if !self.visited.insert(step.ty) {
                continue;
            }

            self.steps.push(step);

            // An endless type passes this depth again and again, so checking every level finds nothing more.
            if step.depth > 0 && step.depth.is_multiple_of(ENDLESS_REPETITIONS) && self.grows_endlessly() {
                self.endless = true;

                return None;
            }

            return Some(step.ty);
        }

        None
    }

    /// Adds the types of the parts of the type that the walk returned last.
    pub fn add_parts(&mut self, parts: impl IntoIterator<Item = TypeId>) {
        let parent = self
            .steps
            .len()
            .checked_sub(1)
            .expect("a walk returns a type before it has parts");

        self.add(parts, Some(parent), self.steps[parent].depth + 1);
    }

    /// Whether the walk ended because a type contains ever larger versions of itself.
    pub const fn is_endless(&self) -> bool {
        self.endless
    }

    fn add(&mut self, types: impl IntoIterator<Item = TypeId>, parent: Option<usize>, depth: usize) {
        let first = self.pending.len();

        self.pending.extend(types.into_iter().map(|ty| Step { ty, parent, depth }));

        // The walk takes the last one first.
        self.pending[first..].reverse();
    }

    /// Whether the types around the current one keep growing.
    fn grows_endlessly(&self) -> bool {
        self.versions().is_some_and(|(substitution, earlier)| {
            self.values.grows_endlessly(
                earlier.map(SemanticReference::Substitution),
                &SemanticReference::Substitution(substitution),
            )
        })
    }

    /// Whether the type that the walk returned last lies in at least `count` smaller versions of itself.
    pub fn repeats(&self, count: usize) -> bool {
        let Some((substitution, earlier)) = self.versions() else {
            return false;
        };

        let written = self.values.written_arguments(substitution);

        has_at_least(count, earlier, |earlier| {
            written.grow_from(self.values, earlier) || self.values.differs_only_in_constants(earlier, substitution)
        })
    }

    /// Returns the arguments of the named type that the walk returned last, and those of the same type around it. Most
    /// types lie in no other version of themselves, and have nothing to compare.
    fn versions(&self) -> Option<(GenericSubstitutionId, impl Iterator<Item = GenericSubstitutionId>)> {
        let mut named = std::iter::successors(self.steps.last(), |step| step.parent.map(|parent| &self.steps[parent]))
            .filter_map(|step| self.named(step.ty));

        let (definition, substitution) = named.next()?;

        let mut earlier = named
            .filter(move |(earlier, _)| *earlier == definition)
            .map(|(_, substitution)| substitution)
            .peekable();

        earlier.peek()?;

        Some((substitution, earlier))
    }

    /// Returns the named type that a type is, or that it borrows.
    fn named(&self, mut ty: TypeId) -> Option<(NamedTypeSymbolId, GenericSubstitutionId)> {
        loop {
            match self.values.type_data(ty) {
                TypeData::Borrow { target, .. } => ty = *target,
                TypeData::Named { definition, substitution } => return Some((*definition, *substitution)),
                _ => return None,
            }
        }
    }
}

fn has_at_least<V>(count: usize, versions: impl Iterator<Item = V>, is_smaller: impl FnMut(V) -> bool) -> bool {
    versions.map(is_smaller).filter(|is_smaller| *is_smaller).take(count).count() == count
}

/// Generic arguments with all the types that each of them is written with, for comparing them with many others.
pub struct WrittenArguments {
    substitution: GenericSubstitutionId,
    /// The types are empty for a constant.
    arguments: Vec<(GenericArgument, HashSet<TypeId>)>,
}

impl WrittenArguments {
    /// Whether every argument contains the argument of `earlier` at its place, and one of them is larger.
    pub fn grow_from(&self, values: &SemanticValueStore, earlier: GenericSubstitutionId) -> bool {
        let bindings = values.generic_substitution_data(earlier).bindings();

        earlier != self.substitution
            && bindings.len() == self.arguments.len()
            && bindings
                .iter()
                .zip(&self.arguments)
                .all(|(earlier, (later, types))| match earlier.argument() {
                    GenericArgument::Type(earlier) => types.contains(&earlier),
                    earlier => earlier == *later,
                })
    }
}

impl SemanticValueStore {
    /// Returns generic arguments with the types that they are written with.
    pub fn written_arguments(&self, substitution: GenericSubstitutionId) -> WrittenArguments {
        let arguments = self
            .generic_substitution_data(substitution)
            .bindings()
            .iter()
            .map(|binding| {
                let mut types = HashSet::new();

                if let GenericArgument::Type(ty) = binding.argument() {
                    self.reach_references(
                        ty,
                        |reference, report| self.written_references(reference, report),
                        |reference| {
                            if let SemanticReference::Type(ty) = reference {
                                types.insert(*ty);
                            }

                            false
                        },
                    );
                }

                (binding.argument(), types)
            })
            .collect();

        WrittenArguments { substitution, arguments }
    }

    /// Whether so many smaller versions of the same thing lead to `later` that they count as endless. `earlier` has all of
    /// its versions, which are types or the arguments of a named type.
    ///
    /// A larger version doesn't always contain the smaller one, as in `Pair<(X,), (Y,)>` for `Pair<X, Y>`. Only so many
    /// types nest no deeper than a given level, so endlessly many different ones nest deeper and deeper. Constants are the
    /// exception, because one can grow without a sign of it.
    pub fn grows_endlessly(
        &self,
        earlier: impl IntoIterator<Item = SemanticReference>,
        later: &SemanticReference,
    ) -> bool {
        let earlier = earlier.into_iter().collect::<Vec<_>>();

        if earlier.len() < ENDLESS_REPETITIONS {
            return false;
        }

        let mut known = HashMap::new();
        let depth = self.nesting_depth(later, &mut known);

        has_at_least(ENDLESS_REPETITIONS, earlier.into_iter(), |earlier| {
            self.nesting_depth(&earlier, &mut known) < depth
                || matches!(
                    (&earlier, later),
                    (SemanticReference::Substitution(earlier), SemanticReference::Substitution(later))
                        if self.differs_only_in_constants(*earlier, *later)
                )
        })
    }

    /// Returns how deep something nests what it is written with. `known` keeps the depths for later calls.
    fn nesting_depth(&self, whole: &SemanticReference, known: &mut HashMap<SemanticReference, usize>) -> usize {
        let mut pending = vec![(whole.clone(), false)];

        while let Some((reference, knows_parts)) = pending.pop() {
            if known.contains_key(&reference) {
                continue;
            }

            let mut parts = Vec::new();

            self.written_references(reference.clone(), |part| parts.push(part));

            if knows_parts {
                let depth = parts
                    .iter()
                    .filter_map(|part| known.get(part))
                    .max()
                    .map_or(0, |depth| depth + 1);

                known.insert(reference, depth);
            } else {
                pending.push((reference, true));
                pending.extend(parts.into_iter().map(|part| (part, false)));
            }
        }

        known[whole]
    }

    /// Whether two substitutions have the same types and differ in a constant.
    pub fn differs_only_in_constants(&self, left: GenericSubstitutionId, right: GenericSubstitutionId) -> bool {
        left != right
            && self.arguments_match(left, right, |left, right| match (left, right) {
                (GenericArgument::Constant(_), GenericArgument::Constant(_)) => true,
                (left, right) => left == right,
            })
    }

    /// Whether `later` grows from `earlier` or differs from it only in constants, which can grow without a sign of it.
    pub fn enlarges(&self, earlier: GenericSubstitutionId, later: GenericSubstitutionId) -> bool {
        self.written_arguments(later).grow_from(self, earlier) || self.differs_only_in_constants(earlier, later)
    }

    /// Whether `later` is `earlier`, is written with it, or is a larger version of the same named type.
    pub fn is_or_enlarges_type(&self, earlier: TypeId, later: TypeId) -> bool {
        let is_larger_version = match (self.type_data(earlier), self.type_data(later)) {
            (
                TypeData::Named { definition: earlier, substitution: old },
                TypeData::Named { definition: later, substitution: new },
            ) => earlier == later && self.enlarges(*old, *new),
            _ => false,
        };

        is_larger_version || self.contains_type(later, earlier)
    }

    fn arguments_match(
        &self,
        left: GenericSubstitutionId,
        right: GenericSubstitutionId,
        matches: impl Fn(GenericArgument, GenericArgument) -> bool,
    ) -> bool {
        let left = self.generic_substitution_data(left).bindings();
        let right = self.generic_substitution_data(right).bindings();

        left.len() == right.len()
            && left
                .iter()
                .zip(right)
                .all(|(left, right)| matches(left.argument(), right.argument()))
    }

    /// Whether `outer` is `inner` or is written with it.
    pub fn contains_type(&self, outer: TypeId, inner: TypeId) -> bool {
        self.reaches_type(outer, inner, |reference, report| self.written_references(reference, report))
    }

    /// Whether `outer` is `inner` or names it, also in the clauses of a callable type. A condition doesn't name the type of
    /// a value that it speaks of, or of a value whose method it calls.
    pub fn names_type(&self, outer: TypeId, inner: TypeId) -> bool {
        self.reaches_type(outer, inner, |reference, report| {
            let term = match reference {
                SemanticReference::Type(ty) => return self.type_data(ty).references(report),
                SemanticReference::ConstantTerm(term) => term,
                _ => return self.written_references(reference, report),
            };

            match self.constant_term_data(term) {
                ConstantTermData::Typed { term, .. } => report(SemanticReference::ConstantTerm(*term)),
                ConstantTermData::Unnamed { .. } => {}
                ConstantTermData::Call {
                    callable,
                    implementation: Some(CallImplementation::Required(requirement)),
                    arguments,
                    ..
                } if requirement.subject() == inner => {
                    report(SemanticReference::CallableInstance(*callable));
                    report(SemanticReference::TraitApplication(requirement.trait_application()));

                    for argument in arguments.iter() {
                        report(SemanticReference::ConstantTerm(*argument));
                    }
                }
                ConstantTermData::DefaultValue {
                    substitution,
                    implementation: Some(CallImplementation::Required(requirement)),
                    arguments,
                    ..
                } if requirement.subject() == inner => {
                    report(SemanticReference::Substitution(*substitution));
                    report(SemanticReference::TraitApplication(requirement.trait_application()));

                    for argument in arguments.iter() {
                        report(SemanticReference::ConstantTerm(*argument));
                    }
                }
                _ => self.written_references(reference, report),
            }
        })
    }

    fn reaches_type(
        &self,
        outer: TypeId,
        inner: TypeId,
        references: impl Fn(SemanticReference, &mut dyn FnMut(SemanticReference)),
    ) -> bool {
        self.reach_references(outer, references, |reference| *reference == SemanticReference::Type(inner))
    }

    /// Passes everything that `outer` leads to through `references` to `visit`, each once, until `visit` finds what it
    /// looks for. Returns whether it did.
    fn reach_references(
        &self,
        outer: TypeId,
        references: impl Fn(SemanticReference, &mut dyn FnMut(SemanticReference)),
        mut visit: impl FnMut(&SemanticReference) -> bool,
    ) -> bool {
        let mut seen = HashSet::new();
        let mut pending = vec![SemanticReference::Type(outer)];

        while let Some(reference) = pending.pop() {
            if !seen.insert(reference.clone()) {
                continue;
            }

            if visit(&reference) {
                return true;
            }

            references(reference, &mut |part| pending.push(part));
        }

        false
    }
}
