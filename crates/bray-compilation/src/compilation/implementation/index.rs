use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use super::family::{ImplementationFamilyKey, ImplementationFamilySubject};
use bray_base::shared_slice;
use bray_diagnostics::DiagnosticBag;
use bray_symbols::{
    BorrowKind, GenericConstraintTemplate, GenericDeclarationTemplate, GenericParameterSymbolId,
    ImplementationSymbolId, NamedTypeSymbolId, SemanticValueStore, SymbolKey, TargetDependency, TraitApplicationId,
    TypeData, TypeId,
};

/// A header subject's prefilter: a generic subject, any type with parts, or the outermost form of the subject, one
/// borrow layer deep.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
enum SubjectBucket {
    Generic,
    AnyParts,
    BorrowGeneric(BorrowKind),
    Form(SubjectForm),
    BorrowForm(BorrowKind, SubjectForm),
    Exact(TypeId),
}

/// The outermost form of a type. Headers with the same form can match the same types.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
enum SubjectForm {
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

    /// Marks a built-in implementation for the types that get its trait from their parts, whose one parameter stands for
    /// the whole type. The index offers it only for types that can have parts.
    pub(super) const fn for_parts(mut self, for_parts: bool) -> Self {
        self.for_parts = for_parts;

        self
    }

    /// Whether this is a built-in implementation for the types that get its trait from their parts. Its one parameter
    /// stands for the whole type.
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

    pub(super) const fn diagnostics(&self) -> &DiagnosticBag {
        &self.diagnostics
    }

    pub(super) fn family_key(&self, values: &SemanticValueStore) -> Option<ImplementationFamilyKey> {
        let application = values.trait_application_data(self.trait_application);

        ImplementationFamilySubject::from_type(self.subject, values)
            .map(|subject| ImplementationFamilyKey::new(subject, application.definition()))
    }
}

/// The headers of the participating implementations of one trait.
#[derive(Debug, Hash, PartialEq)]
pub(in crate::compilation) struct ImplementationHeaderIndex {
    headers: Vec<ImplementationHeader>,
    /// The positions of the headers for each form of a subject.
    buckets: BTreeMap<SubjectBucket, Vec<usize>>,
}

impl ImplementationHeaderIndex {
    /// Creates the index from headers in key order.
    pub(super) fn new(headers: Vec<ImplementationHeader>, values: &SemanticValueStore) -> Self {
        let mut buckets: BTreeMap<SubjectBucket, Vec<usize>> = BTreeMap::new();

        for (position, header) in headers.iter().enumerate() {
            buckets.entry(subject_bucket(header, values)).or_default().push(position);
        }

        Self { headers, buckets }
    }

    /// Returns the headers that can match a subject, in key order.
    pub(in crate::compilation) fn compatible_headers(
        &self,
        subject: TypeId,
        values: &SemanticValueStore,
    ) -> Vec<&ImplementationHeader> {
        let mut positions = query_buckets(subject, values)
            .iter()
            .filter_map(|bucket| self.buckets.get(bucket))
            .flatten()
            .copied()
            .collect::<Vec<_>>();

        positions.sort_unstable();

        positions.into_iter().map(|position| &self.headers[position]).collect()
    }

    /// Returns all headers in key order.
    pub(in crate::compilation) fn headers(&self) -> &[ImplementationHeader] {
        &self.headers
    }

    pub(in crate::compilation) fn header(
        &self,
        implementation: ImplementationSymbolId,
    ) -> Option<&ImplementationHeader> {
        self.headers.iter().find(|header| header.implementation() == implementation)
    }
}

fn subject_bucket(header: &ImplementationHeader, values: &SemanticValueStore) -> SubjectBucket {
    if header.for_parts {
        return SubjectBucket::AnyParts;
    }

    let parameters = header.parameters().iter().copied().collect::<BTreeSet<_>>();

    classify_subject(header.subject, &parameters, values)
}

fn classify_subject(
    subject: TypeId,
    parameters: &BTreeSet<GenericParameterSymbolId>,
    values: &SemanticValueStore,
) -> SubjectBucket {
    let is_parameter = |ty: TypeId| {
        matches!(values.type_data(ty), TypeData::TypeParameter(parameter)
            if parameters.contains(&GenericParameterSymbolId::Type(*parameter)))
    };

    // The index is built before type members have their values, so one can be any type.
    let is_open =
        |ty: TypeId| is_parameter(ty) || matches!(values.type_data(ty), TypeData::TypeValuedMemberProjection { .. });

    if is_open(subject) {
        return SubjectBucket::Generic;
    }

    if let TypeData::Borrow { kind, target } = values.type_data(subject)
        && is_open(*target)
    {
        return SubjectBucket::BorrowGeneric(*kind);
    }

    form_bucket(subject, values)
}

fn query_buckets(subject: TypeId, values: &SemanticValueStore) -> Vec<SubjectBucket> {
    let mut buckets = vec![form_bucket(subject, values), SubjectBucket::Generic];

    if let TypeData::Tuple(_) | TypeData::Named { .. } = values.type_data(subject) {
        buckets.push(SubjectBucket::AnyParts);
    }

    if let TypeData::Borrow { kind, .. } = values.type_data(subject) {
        buckets.push(SubjectBucket::BorrowGeneric(*kind));
    }

    buckets
}

fn form_bucket(subject: TypeId, values: &SemanticValueStore) -> SubjectBucket {
    let data = values.type_data(subject);

    if let TypeData::Borrow { kind, target } = data
        && let Some(form) = subject_form(values.type_data(*target))
    {
        return SubjectBucket::BorrowForm(*kind, form);
    }

    subject_form(data).map_or(SubjectBucket::Exact(subject), SubjectBucket::Form)
}

fn subject_form(data: &TypeData) -> Option<SubjectForm> {
    Some(match data {
        TypeData::Named { definition, .. } => SubjectForm::Named(*definition),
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
        | TypeData::TypeValuedMemberProjection { .. } => return None,
    })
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
