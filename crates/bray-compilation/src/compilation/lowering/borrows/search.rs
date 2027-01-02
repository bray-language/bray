use hashbrown::HashSet;

use bray_compiler_known::RepresentationRole;
use bray_symbols::{
    BorrowKind, CallableAbi, GenericArgument, GenericSubstitutionId, NamedTypeSymbolId, SelfTypeContext,
    SemanticReference, SemanticValueStore, TraitApplicationId, TypeCondition, TypeData, TypeId,
};

use super::super::elaboration::is_plain;
use super::content::{Content, TypeContents};
use crate::compilation::Compilation;
use crate::compilation::basic_types::BasicType;
use crate::compilation::overlap::type_parameter_may_be;
use crate::compilation::substitution::open_named_type;
use crate::fact::FactQueryError;

/// The named types that a search is in or has been in.
#[derive(Default)]
struct Visiting {
    /// The types around the current one, from the outermost one on.
    around: Vec<(NamedTypeSymbolId, GenericSubstitutionId)>,
    /// All types that the search went into from the outermost one. It finds what it looks for once, wherever that is.
    entered: HashSet<(NamedTypeSymbolId, GenericSubstitutionId)>,
}

impl Compilation {
    /// Returns whether a value of a type can contain a borrow or a raw pointer.
    pub(in crate::compilation) fn may_contain_borrow(&self, ty: TypeId) -> Result<bool, FactQueryError> {
        self.may_contain(ty, &mut TypeContents::borrows())
    }

    /// Returns whether a value of a type can have storage of its own that changes behind a shared borrow.
    pub(in crate::compilation) fn may_have_open_storage(&self, ty: TypeId) -> Result<bool, FactQueryError> {
        self.may_contain(ty, &mut TypeContents::open_storage())
    }

    /// Returns whether a value of a type can contain what `known` is about.
    pub(in crate::compilation::lowering) fn may_contain(
        &self,
        ty: TypeId,
        known: &mut TypeContents,
    ) -> Result<bool, FactQueryError> {
        self.may_contain_within(ty, &mut Visiting::default(), known)
    }

    fn may_contain_within(
        &self,
        ty: TypeId,
        visiting: &mut Visiting,
        known: &mut TypeContents,
    ) -> Result<bool, FactQueryError> {
        if let Some(contains) = known.types.get(&ty) {
            return Ok(*contains);
        }

        let values = self.semantic_value_store()?;
        let available = self.available_compiler_known_symbols();

        let is_whole = match known.content {
            Content::Whole { ty: whole, .. } => ty == whole || may_be_struct(values, ty, whole),
            _ => false,
        };

        if is_whole {
            known.types.insert(ty, true);

            return Ok(true);
        }

        let contains = match values.type_data(ty) {
            TypeData::Borrow { kind, target } => self.borrow_may_contain(*kind, *target, visiting, known)?,
            TypeData::ExactInteger { .. } => false,
            TypeData::Callable(callable) => {
                let makes_unknown = |ty: TypeId| !values.type_is_concrete(ty);

                // What a callable captured isn't part of its type. One with a foreign ABI is only the address of code.
                matches!(known.content, Content::Callable)
                    || callable.abi() == CallableAbi::Bray
                        && matches!(known.content, Content::RawPointer { .. } | Content::Whole { .. })
                    || matches!(known.content, Content::BorrowingCallable)
                        && self.may_contain(callable.result(), &mut TypeContents::borrows())?
                    || matches!(known.content, Content::OutsideCode)
                        && (makes_unknown(callable.result())
                            || callable.parameters().iter().any(|parameter| {
                                matches!(
                                    values.type_data(parameter.ty()),
                                    TypeData::Borrow { kind: BorrowKind::Mutable, target } if makes_unknown(*target)
                                )
                            }))
            }
            TypeData::Tuple(elements) => self.any_may_contain(elements.iter().copied(), visiting, known)?,
            TypeData::Array { element, .. }
            | TypeData::FlexibleArray(element)
            | TypeData::Slice(element)
            | TypeData::Nullable(element) => self.may_contain_within(*element, visiting, known)?,
            TypeData::OwnedIndirection { target, .. } => self.may_contain_within(*target, visiting, known)?,
            TypeData::Named { definition, .. }
                if matches!(
                    known.content,
                    Content::SharedChange | Content::OpenStorage | Content::MutableAccess
                ) && self.basic_type(*definition).is_some_and(BasicType::has_open_storage) =>
            {
                true
            }
            TypeData::Named { definition, substitution }
                if matches!(known.content, Content::Guarded { .. })
                    && let Some((basic, content)) = self.basic_content_of(*definition, *substitution)?
                    && basic.takes_borrows() =>
            {
                let targets = known
                    .targets
                    .as_mut()
                    .expect("a search for guarded storage looks at its content");

                self.may_contain(content, targets)?
            }
            // Shared memory can't be changed through its address, except for what its own type lets code change.
            TypeData::Named { definition, substitution }
                if matches!(known.content, Content::ChangingBorrow { pointers: true })
                    && let Some((basic, content)) = self.basic_content_of(*definition, *substitution)?
                    && basic.shares_address() =>
            {
                self.may_contain(content, known.changed_targets())?
            }
            TypeData::Named { definition, substitution }
                if let Some((basic, content)) = self.basic_content_of(*definition, *substitution)?
                    && known.content.looks_into_owned_memory(basic) =>
            {
                self.may_contain_within(content, visiting, known)?
            }
            TypeData::Named { definition, substitution } => match available.type_representation(values, ty) {
                Some(role @ RepresentationRole::RawPointer) if matches!(known.content, Content::Whole { .. }) => {
                    let target = available
                        .unary_representation_argument(values, role, ty)
                        .expect("a raw pointer keeps the type that it points to");

                    // Memory is also addressed by its bytes, whatever it holds.
                    available.type_representation(values, target) == Some(RepresentationRole::ScalarU8)
                        || self.may_contain_within(target, visiting, known)?
                }
                Some(role @ RepresentationRole::RawPointer) => match known.content {
                    Content::Behind | Content::RawPointer { .. } if known.targets.is_some() => {
                        let target = available
                            .unary_representation_argument(values, role, ty)
                            .expect("a raw pointer keeps the type that it points to");

                        self.leads_to_contents(target, visiting, known)?
                    }
                    Content::RawPointer { .. }
                    | Content::UnknownPartOrPointer
                    | Content::ChangingBorrow { pointers: true }
                    | Content::SharedPlace
                    | Content::MutableAccess
                    | Content::Borrow
                    | Content::LentBorrow => true,
                    // The pointer can address what a borrow of its target type borrows.
                    Content::Place { target, pointers, .. } => {
                        pointers && available.unary_representation_argument(values, role, ty) == Some(target)
                    }
                    _ => false,
                },
                Some(RepresentationRole::FunctionPointer | RepresentationRole::DevicePointer) => {
                    matches!(
                        known.content,
                        Content::RawPointer { .. }
                            | Content::UnknownPartOrPointer
                            | Content::ChangingBorrow { pointers: true }
                            | Content::SharedPlace
                            | Content::MutableAccess
                    )
                }
                Some(role) if is_plain(role) => false,
                Some(role @ (RepresentationRole::Atomic | RepresentationRole::Uninit)) => {
                    let element = available
                        .unary_representation_argument(values, role, ty)
                        .expect("protected storage keeps its payload type");

                    self.may_contain_within(element, visiting, known)?
                }
                Some(RepresentationRole::Future | RepresentationRole::Task)
                    if matches!(known.content, Content::Place { .. } | Content::ChangeablePlace) =>
                {
                    false
                }
                Some(role @ (RepresentationRole::Future | RepresentationRole::Task)) => match known.content {
                    // The code that runs got all its inputs when the call was made.
                    Content::StoredLentBorrow
                    | Content::OutsideCode
                    | Content::BorrowingCallable
                    | Content::Callable
                    | Content::UnknownPart
                    | Content::UnknownPartOrPointer
                    | Content::ChangingBorrow { .. }
                    | Content::Guarded { .. }
                    | Content::SharedChange => {
                        let completion = available
                            .unary_representation_argument(values, role, ty)
                            .expect("a future keeps the type of its completion value");

                        self.may_contain_within(completion, visiting, known)?
                    }
                    _ => true,
                },
                _ => self.fields_may_contain(*definition, *substitution, visiting, known)?,
            },
            TypeData::ContextualSelf(SelfTypeContext::NamedType(definition)) => {
                let context = self.binding_context(&self.state.cancellation)?;
                let subject = open_named_type(&context, *definition)?;

                self.may_contain_within(subject, visiting, known)?
            }
            // Only a condition says what a type that the body doesn't know can't hold.
            TypeData::TypeParameter(_)
            | TypeData::ContextualSelf(SelfTypeContext::Trait(_))
            | TypeData::TypeValuedMemberProjection { .. }
            | TypeData::TraitView(_)
                if known.content.is_absent_from_self_contained()
                    && self.type_condition_holds(
                        TypeCondition::SelfContained,
                        ty,
                        &known.premises,
                        &self.state.cancellation,
                    )? =>
            {
                false
            }
            // What a type that the body doesn't know can hold in guarded storage is what it can hold at all.
            TypeData::TypeParameter(_)
            | TypeData::ContextualSelf(SelfTypeContext::Trait(_))
            | TypeData::TypeValuedMemberProjection { .. }
            | TypeData::TraitView(_)
                if matches!(known.content, Content::Guarded { unknown: true }) =>
            {
                let targets = known
                    .targets
                    .as_mut()
                    .expect("a search for guarded storage looks at its content");

                self.may_contain(ty, targets)?
            }
            TypeData::TypeParameter(_) => known.content.may_be_in_unknown_type(true),
            TypeData::ContextualSelf(SelfTypeContext::Trait(_)) => known.content.may_be_in_unknown_type(false),
            // An implementation can build its type member from the types that it is for.
            TypeData::TypeValuedMemberProjection { subject, application, .. } => {
                known.content.may_be_in_unknown_type(false)
                    || self.member_may_contain(*subject, *application, visiting, known)?
            }
            // Code that gets a trait view can only call the trait, whose declarations have no place for a borrow that
            // the body lends.
            TypeData::TraitView(_) if matches!(known.content, Content::Place { .. } | Content::ChangeablePlace) => {
                false
            }
            // Code that runs a generator gives it nothing, and gets only its elements.
            TypeData::Generator(element) if matches!(known.content, Content::Guarded { .. }) => {
                self.may_contain_within(*element, visiting, known)?
            }
            TypeData::Error
            | TypeData::ContextualSelf(SelfTypeContext::Implementation(_))
            | TypeData::Generator(_)
            | TypeData::TraitView(_) => true,
        };

        // A type that is still being visited counted as containing nothing, so only the outermost answer is final.
        if contains || visiting.around.is_empty() {
            known.types.insert(ty, contains);
        }

        Ok(contains)
    }

    /// Returns whether a borrow of a type is or leads to what a search looks for.
    fn borrow_may_contain(
        &self,
        kind: BorrowKind,
        target: TypeId,
        visiting: &mut Visiting,
        known: &mut TypeContents,
    ) -> Result<bool, FactQueryError> {
        let contains = match known.content {
            Content::Place { kind: lent, target: reached, .. } => {
                target == reached && (kind == lent || kind == BorrowKind::Shared)
                    || kind == BorrowKind::Mutable && self.may_contain_within(target, visiting, known)?
            }
            Content::PartPlace { of } => {
                let is_part = match self.semantic_value_store()?.type_data(target) {
                    // A view can show any value.
                    TypeData::TraitView(_) => true,
                    // An array of the elements is a slice of them too.
                    TypeData::Slice(element) => self.may_contain(of, &mut TypeContents::whole(*element, true))?,
                    _ => self.may_contain(of, &mut TypeContents::whole(target, true))?,
                };

                is_part || kind == BorrowKind::Mutable && self.may_contain_within(target, visiting, known)?
            }
            Content::Borrow | Content::Reference | Content::LentBorrow | Content::LentReference => true,
            Content::Behind => self.leads_to_contents(target, visiting, known)?,
            Content::Shared if kind == BorrowKind::Mutable => self.may_contain_within(target, visiting, known)?,
            Content::Shared => {
                let targets = known.targets.as_mut().expect("a search behind borrows looks at their targets");

                self.may_contain(target, targets)?
            }
            Content::MutableBorrow => kind == BorrowKind::Mutable,
            Content::SharedPlace => kind == BorrowKind::Shared || self.may_contain_within(target, visiting, known)?,
            Content::MutableAccess => {
                kind == BorrowKind::Mutable || self.may_contain_within(target, visiting, known)?
            }
            Content::ChangingBorrow { .. } => {
                kind == BorrowKind::Mutable || self.may_contain(target, known.changed_targets())?
            }
            // What lies behind a borrow is no part of the value.
            Content::Completion | Content::UnknownPart | Content::UnknownPartOrPointer | Content::OpenStorage => false,
            Content::Whole { .. } => kind == BorrowKind::Mutable && self.may_contain_within(target, visiting, known)?,
            Content::RawPointer { behind_shared: false } if kind == BorrowKind::Shared => false,
            Content::OutsideCode | Content::BorrowingCallable | Content::Callable | Content::RawPointer { .. } => {
                self.may_contain_within(target, visiting, known)?
            }
            Content::StoredBorrow | Content::StoredLentBorrow | Content::ShownStore | Content::ChangeablePlace => {
                let targets = known
                    .targets
                    .as_mut()
                    .expect("a search for mutable borrows looks at their targets");

                let through_mutable = kind == BorrowKind::Mutable && self.may_contain(target, targets)?;

                let guarded = known
                    .guarded
                    .as_mut()
                    .expect("a search for what code can change looks into guarded storage");

                through_mutable || self.may_contain(target, guarded)?
            }
            // Guarded and atomic storage behind a borrow of either kind can change.
            Content::Guarded { .. } | Content::SharedChange => self.may_contain_within(target, visiting, known)?,
        };

        Ok(contains)
    }

    /// Returns whether a type member that the body doesn't know can contain what a search looks for, because the type or
    /// the trait arguments that its implementation is for do.
    fn member_may_contain(
        &self,
        subject: TypeId,
        application: TraitApplicationId,
        visiting: &mut Visiting,
        known: &mut TypeContents,
    ) -> Result<bool, FactQueryError> {
        let values = self.semantic_value_store()?;
        let application = values.trait_application_data(application);
        let substitution = values.generic_substitution_data(application.substitution());

        let sources = substitution
            .bindings()
            .iter()
            .filter_map(|binding| match binding.argument() {
                GenericArgument::Type(ty) => Some(ty),
                GenericArgument::Constant(_) => None,
            })
            .chain([subject]);

        // The member can borrow another type than the ones that it is made from.
        if matches!(known.content, Content::Place { .. } | Content::PartPlace { .. }) {
            let mut places = TypeContents::places();

            for ty in sources {
                if self.may_contain(ty, &mut places)? {
                    return Ok(true);
                }
            }

            return Ok(false);
        }

        self.any_may_contain(sources, visiting, known)
    }

    /// Returns whether a borrow or a raw pointer of a type leads to what a search behind them looks for.
    fn leads_to_contents(
        &self,
        target: TypeId,
        visiting: &mut Visiting,
        known: &mut TypeContents,
    ) -> Result<bool, FactQueryError> {
        let targets = known.targets.as_mut().expect("a search behind borrows looks at their targets");

        Ok(self.may_contain(target, targets)? || self.may_contain_within(target, visiting, known)?)
    }

    /// Returns whether some field of a named type can contain it. A type that keeps growing within itself can.
    fn fields_may_contain(
        &self,
        definition: NamedTypeSymbolId,
        substitution: GenericSubstitutionId,
        visiting: &mut Visiting,
        known: &mut TypeContents,
    ) -> Result<bool, FactQueryError> {
        let values = self.semantic_value_store()?;

        if !visiting.entered.insert((definition, substitution)) {
            return Ok(false);
        }

        let earlier = visiting
            .around
            .iter()
            .filter(|(around, _)| *around == definition)
            .map(|(_, earlier)| SemanticReference::Substitution(*earlier));

        if values.grows_endlessly(earlier, &SemanticReference::Substitution(substitution)) {
            return Ok(true);
        }

        visiting.around.push((definition, substitution));

        let contains = self.some_field_may_contain(definition, substitution, visiting, known);

        visiting.around.pop();

        // An answer below the outermost type can lack what the types around it contain, so the next search starts anew.
        if visiting.around.is_empty() {
            visiting.entered.clear();
        }

        contains
    }

    fn some_field_may_contain(
        &self,
        definition: NamedTypeSymbolId,
        substitution: GenericSubstitutionId,
        visiting: &mut Visiting,
        known: &mut TypeContents,
    ) -> Result<bool, FactQueryError> {
        let cancellation = &self.state.cancellation;

        if let Some(element) = self.raw_buffer_element(definition, substitution, cancellation)? {
            let contains = self.may_contain_within(element, visiting, known)?;

            // A buffer owns the memory that its pointer leads to, so nothing else is there.
            if contains || matches!(known.content, Content::Whole { .. }) {
                return Ok(contains);
            }
        }

        let Some(fields) = self.known_fields(definition, substitution, cancellation)? else {
            return Ok(true);
        };

        self.any_may_contain(fields.iter().map(|field| field.ty), visiting, known)
    }

    /// Returns whether one of the types can contain what a search looks for. It stops at the first one, because each part
    /// can itself have several parts that grow endlessly.
    fn any_may_contain(
        &self,
        types: impl IntoIterator<Item = TypeId>,
        visiting: &mut Visiting,
        known: &mut TypeContents,
    ) -> Result<bool, FactQueryError> {
        for ty in types {
            if self.may_contain_within(ty, visiting, known)? {
                return Ok(true);
            }
        }

        Ok(false)
    }
}

/// Whether a type may be the same struct as `whole`, with any generic arguments.
fn may_be_struct(values: &SemanticValueStore, ty: TypeId, whole: TypeId) -> bool {
    match values.type_data(ty) {
        TypeData::Named { definition, .. } => {
            matches!(values.type_data(whole), TypeData::Named { definition: whole, .. } if whole == definition)
        }
        TypeData::TypeParameter(parameter) => type_parameter_may_be(values, *parameter, whole),
        TypeData::ContextualSelf(SelfTypeContext::Trait(_)) | TypeData::TypeValuedMemberProjection { .. } => true,
        _ => false,
    }
}
