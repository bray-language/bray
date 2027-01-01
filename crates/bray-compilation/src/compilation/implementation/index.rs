use std::collections::BTreeMap;
use std::convert::Infallible;
use std::sync::Arc;

use super::family::{ImplementationFamilyKey, ImplementationFamilySubject};
use bray_base::shared_slice;
use bray_diagnostics::DiagnosticBag;
use bray_package_interface::{InterfaceSymbolReference, InterfaceType, OutlinedImplementation};
use bray_symbols::{
    BorrowKind, GenericConstraintTemplate, GenericDeclarationTemplate, GenericParameterSymbolId,
    ImplementationSymbolId, NamedTypeSymbolId, SemanticIds, SemanticValueStore, SymbolKey, TargetDependency,
    TraitApplicationId, TypeData, TypeId,
};

/// A header subject's prefilter: a generic subject, any type with parts, or the outermost form of the subject, one
/// borrow layer deep.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub(super) enum SubjectBucket {
    Generic,
    AnyParts,
    BorrowGeneric(BorrowKind),
    Form(SubjectForm),
    BorrowForm(BorrowKind, SubjectForm),
    Exact(TypeId),
}

/// The outermost form of a type. Headers with the same form can match the same types.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub(super) enum SubjectForm {
    Named(NamedTypeSymbolId),
    Tuple(usize),
    Array,
    FlexibleArray,
    Slice,
    Generator,
    Nullable,
    Borrow(BorrowKind),
    TraitView,
    OwnedIndirection,
    Callable,
}

#[derive(Clone, Debug, Hash, PartialEq)]
pub(in crate::compilation) struct ImplementationHeader {
    key: SymbolKey,
    implementation: ImplementationSymbolId,
    subject: TypeId,
    trait_application: TraitApplicationId,
    generic: GenericDeclarationTemplate,
    target_dependencies: Arc<[TargetDependency]>,
    diagnostics: DiagnosticBag,
    for_parts: bool,
}

impl ImplementationHeader {
    pub(super) fn new(
        key: SymbolKey,
        implementation: ImplementationSymbolId,
        subject: TypeId,
        trait_application: TraitApplicationId,
        generic: GenericDeclarationTemplate,
        target_dependencies: impl IntoIterator<Item = TargetDependency>,
        diagnostics: DiagnosticBag,
    ) -> Self {
        Self {
            key,
            implementation,
            subject,
            trait_application,
            generic,
            target_dependencies: shared_slice(target_dependencies),
            diagnostics,
            for_parts: false,
        }
    }

    /// Marks an implementation for the types that get its trait from their parts, whose subject is a parameter for the
    /// whole type. The index offers it only for types that can have parts.
    pub(super) const fn for_parts(mut self, for_parts: bool) -> Self {
        self.for_parts = for_parts;

        self
    }

    /// Whether this is an implementation for the types that get its trait from their parts. Its subject is a parameter for
    /// the whole type.
    pub(in crate::compilation) const fn is_for_parts(&self) -> bool {
        self.for_parts
    }

    /// Returns this header with another spelling of the same subject and trait application.
    pub(super) fn with_application(&self, subject: TypeId, trait_application: TraitApplicationId) -> Self {
        // The other parts of a header are shared.
        Self { subject, trait_application, ..self.clone() }
    }

    pub(in crate::compilation) const fn key(&self) -> &SymbolKey {
        &self.key
    }

    pub(in crate::compilation) const fn implementation(&self) -> ImplementationSymbolId {
        self.implementation
    }

    pub(in crate::compilation) const fn subject(&self) -> TypeId {
        self.subject
    }

    pub(in crate::compilation) const fn trait_application(&self) -> TraitApplicationId {
        self.trait_application
    }

    pub(in crate::compilation) fn parameters(&self) -> &[GenericParameterSymbolId] {
        self.generic.parameters()
    }

    pub(in crate::compilation) const fn generic(&self) -> &GenericDeclarationTemplate {
        &self.generic
    }

    pub(super) fn constraints(&self) -> &[GenericConstraintTemplate] {
        self.generic.constraints()
    }

    pub(super) fn target_dependencies(&self) -> &[TargetDependency] {
        &self.target_dependencies
    }

    pub(in crate::compilation) const fn diagnostics(&self) -> &DiagnosticBag {
        &self.diagnostics
    }

    pub(super) fn family_key(&self, values: &SemanticValueStore) -> Option<ImplementationFamilyKey> {
        let application = values.trait_application_data(self.trait_application);

        ImplementationFamilySubject::from_type(self.subject, values)
            .map(|subject| ImplementationFamilyKey::new(subject, application.definition()))
    }
}

/// The participating implementations of one trait by the form of the type that each is for. It says which headers a
/// question needs. A position counts the implementations of the trait in key order.
#[derive(Debug, Hash, PartialEq)]
pub(in crate::compilation) struct ImplementationIndex {
    subjects: Vec<SubjectBucket>,
    positions: BTreeMap<SubjectBucket, Vec<usize>>,
}

impl ImplementationIndex {
    /// Creates the index from the subjects of the implementations in key order.
    pub(super) fn new(subjects: Vec<SubjectBucket>) -> Self {
        let positions = positions_by(subjects.iter().copied());

        Self { subjects, positions }
    }

    /// Returns the positions of the implementations that can match a subject, in key order.
    pub(super) fn compatible(&self, subject: TypeId, values: &SemanticValueStore) -> Vec<usize> {
        let mut positions = query_buckets(subject, values)
            .iter()
            .filter_map(|bucket| self.positions.get(bucket))
            .flatten()
            .copied()
            .collect::<Vec<_>>();

        positions.sort_unstable();

        positions
    }

    /// Returns the positions of each two implementations whose subjects can overlap, in key order.
    pub(super) fn possible_overlaps(&self) -> impl Iterator<Item = [usize; 2]> {
        let by_form = positions_by(self.subjects.iter().map(|subject| subject.outer_form()));

        self.subjects.iter().enumerate().flat_map(move |(first, subject)| {
            let of_form = |form| by_form.get(&form).map(Vec::as_slice).unwrap_or_default();

            let mut others = match subject.outer_form() {
                None => (first + 1..self.subjects.len()).collect::<Vec<_>>(),
                form => [of_form(form), of_form(None)].concat(),
            };

            others.retain(|second| *second > first);
            others.sort_unstable();

            others.into_iter().map(move |second| [first, second])
        })
    }
}

fn positions_by<K: Ord>(keys: impl Iterator<Item = K>) -> BTreeMap<K, Vec<usize>> {
    let mut positions = BTreeMap::<_, Vec<_>>::new();

    for (position, key) in keys.enumerate() {
        positions.entry(key).or_default().push(position);
    }

    positions
}

impl SubjectBucket {
    /// Returns the bucket of the subject of a header.
    pub(super) fn of_header(header: &ImplementationHeader, values: &SemanticValueStore) -> Self {
        if header.for_parts {
            return Self::AnyParts;
        }

        let layer = |ty: TypeId| match values.type_data(ty) {
            TypeData::TypeParameter(parameter)
                if header.parameters().contains(&GenericParameterSymbolId::Type(*parameter)) =>
            {
                SubjectLayer::Open
            }
            // The index is built before type members have their values, so one can be any type.
            TypeData::TypeValuedMemberProjection { .. } => SubjectLayer::Open,
            data => SubjectLayer::of_closed(data),
        };

        let borrowed = match values.type_data(header.subject) {
            TypeData::Borrow { target, .. } => Some(layer(*target)),
            _ => None,
        };

        Self::from_layers(layer(header.subject), borrowed).unwrap_or(Self::Exact(header.subject))
    }

    /// Returns the bucket of the subject of an implementation in the outline of a package. `resolve` finds the types that
    /// the package names.
    pub(super) fn of_outlined<E>(
        implementation: &OutlinedImplementation,
        mut resolve: impl FnMut(&InterfaceSymbolReference) -> Result<NamedTypeSymbolId, E>,
    ) -> Result<Self, E> {
        let mut layer = |data: &InterfaceType| {
            match data {
                // Only parameters of the implementation itself appear in its subject.
                TypeData::TypeParameter(_) | TypeData::TypeValuedMemberProjection { .. } => Ok(SubjectLayer::Open),
                data => SubjectLayer::try_of_closed(data, &mut resolve),
            }
        };

        let subject = layer(implementation.subject())?;
        let borrowed = implementation.borrowed().map(&mut layer).transpose()?;

        // A search can always offer a header. The match decides.
        Ok(Self::from_layers(subject, borrowed).unwrap_or(Self::Generic))
    }

    /// Returns the bucket that the outermost layer of a type and the one behind its borrow give, if they have a form.
    const fn from_layers(subject: SubjectLayer, borrowed: Option<SubjectLayer>) -> Option<Self> {
        match (subject, borrowed) {
            (SubjectLayer::Open, _) => Some(Self::Generic),
            (SubjectLayer::Form(SubjectForm::Borrow(kind)), Some(SubjectLayer::Open)) => {
                Some(Self::BorrowGeneric(kind))
            }
            (SubjectLayer::Form(SubjectForm::Borrow(kind)), Some(SubjectLayer::Form(form))) => {
                Some(Self::BorrowForm(kind, form))
            }
            (SubjectLayer::Form(form), _) => Some(Self::Form(form)),
            (SubjectLayer::Other, _) => None,
        }
    }

    /// Returns what all subjects that can overlap with this one have in common, or nothing when it can be any type.
    const fn outer_form(self) -> Option<Self> {
        match self {
            Self::Generic | Self::AnyParts => None,
            Self::BorrowGeneric(kind) | Self::BorrowForm(kind, _) => Some(Self::Form(SubjectForm::Borrow(kind))),
            Self::Form(_) | Self::Exact(_) => Some(self),
        }
    }
}

/// The outermost layer of the subject of an implementation.
#[derive(Clone, Copy)]
enum SubjectLayer {
    /// A parameter of the implementation or a type member, which can be any type.
    Open,
    Form(SubjectForm),
    Other,
}

impl SubjectLayer {
    /// Returns the layer of a type that isn't open.
    fn of_closed(data: &TypeData) -> Self {
        let Ok(layer) = Self::try_of_closed(data, |definition| Ok::<_, Infallible>(*definition));

        layer
    }

    /// Returns the layer of a type that isn't open. `resolve` finds the definition of a named type.
    fn try_of_closed<I: SemanticIds, E>(
        data: &TypeData<I>,
        resolve: impl FnOnce(&I::Symbol<NamedTypeSymbolId>) -> Result<NamedTypeSymbolId, E>,
    ) -> Result<Self, E> {
        Ok(Self::Form(match data {
            TypeData::Named { definition, .. } => SubjectForm::Named(resolve(definition)?),
            TypeData::Tuple(elements) => SubjectForm::Tuple(elements.len()),
            TypeData::Array { .. } => SubjectForm::Array,
            TypeData::FlexibleArray(_) => SubjectForm::FlexibleArray,
            TypeData::Slice(_) => SubjectForm::Slice,
            TypeData::Generator(_) => SubjectForm::Generator,
            TypeData::Nullable(_) => SubjectForm::Nullable,
            TypeData::Borrow { kind, .. } => SubjectForm::Borrow(*kind),
            TypeData::TraitView(_) => SubjectForm::TraitView,
            TypeData::OwnedIndirection { .. } => SubjectForm::OwnedIndirection,
            TypeData::Callable(_) => SubjectForm::Callable,
            TypeData::Error
            | TypeData::ExactInteger { .. }
            | TypeData::TypeParameter(_)
            | TypeData::ContextualSelf(_)
            | TypeData::TypeValuedMemberProjection { .. } => return Ok(Self::Other),
        }))
    }
}

fn query_buckets(subject: TypeId, values: &SemanticValueStore) -> Vec<SubjectBucket> {
    let data = values.type_data(subject);

    let borrowed = match data {
        TypeData::Borrow { target, .. } => Some(SubjectLayer::of_closed(values.type_data(*target))),
        _ => None,
    };

    let form =
        SubjectBucket::from_layers(SubjectLayer::of_closed(data), borrowed).unwrap_or(SubjectBucket::Exact(subject));

    let mut buckets = vec![form, SubjectBucket::Generic];

    if let TypeData::Tuple(_) | TypeData::Named { .. } = data {
        buckets.push(SubjectBucket::AnyParts);
    }

    if let TypeData::Borrow { kind, .. } = data {
        buckets.push(SubjectBucket::BorrowGeneric(*kind));
    }

    buckets
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use bray_symbols::{
        BorrowKind, GenericOwnerId, GenericSubstitutionData, NamedTypeSymbolId, SemanticValueStore, StructSymbolId,
        SymbolId, TypeData,
    };

    use super::{SubjectBucket, SubjectForm, query_buckets};

    #[test]
    fn borrowed_requirements_search_unwrapped_and_borrow_generic_headers() {
        let values = semantic_values();

        let structure = StructSymbolId::from_symbol_id(SymbolId::new(1));

        let substitution = empty_substitution(&values, structure);

        let named = values
            .intern_type(TypeData::Named {
                definition: NamedTypeSymbolId::Struct(structure),
                substitution,
            })
            .unwrap_or_else(|error| panic!("named type must be valid: {error:?}"));

        let named_borrow = values
            .intern_type(TypeData::Borrow { kind: BorrowKind::Shared, target: named })
            .unwrap_or_else(|error| panic!("named borrow must be valid: {error:?}"));

        assert_eq!(
            query_buckets(named_borrow, &values),
            vec![
                SubjectBucket::BorrowForm(BorrowKind::Shared, SubjectForm::Named(NamedTypeSymbolId::Struct(structure))),
                SubjectBucket::Generic,
                SubjectBucket::BorrowGeneric(BorrowKind::Shared),
            ]
        );

        let tuple = values
            .intern_type(TypeData::Tuple(Arc::from([])))
            .unwrap_or_else(|error| panic!("tuple type must be valid: {error:?}"));

        let tuple_borrow = values
            .intern_type(TypeData::Borrow { kind: BorrowKind::Mutable, target: tuple })
            .unwrap_or_else(|error| panic!("tuple borrow must be valid: {error:?}"));

        assert_eq!(
            query_buckets(tuple_borrow, &values),
            vec![
                SubjectBucket::BorrowForm(BorrowKind::Mutable, SubjectForm::Tuple(0)),
                SubjectBucket::Generic,
                SubjectBucket::BorrowGeneric(BorrowKind::Mutable),
            ]
        );
    }

    fn semantic_values() -> SemanticValueStore {
        SemanticValueStore::try_new().unwrap_or_else(|error| panic!("semantic value store must build: {error:?}"))
    }

    fn empty_substitution(values: &SemanticValueStore, owner: StructSymbolId) -> bray_symbols::GenericSubstitutionId {
        let owner = GenericOwnerId::try_new(owner.into())
            .unwrap_or_else(|| panic!("structure must support generic substitution"));

        let substitution = GenericSubstitutionData::try_new(owner, [], [])
            .unwrap_or_else(|error| panic!("empty substitution must be valid: {error:?}"));

        values
            .intern_generic_substitution(substitution)
            .unwrap_or_else(|error| panic!("empty substitution must be interned: {error:?}"))
    }
}
