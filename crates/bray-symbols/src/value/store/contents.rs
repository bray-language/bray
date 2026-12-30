use super::super::{
    ConstantTermData, ConstantTermId, ConstantValueData, ConstantValueKind, GenericArgument, GenericSubstitutionData,
    SemanticValueStoreId, TypeData,
};
use super::table::SemanticTables;
use crate::{SemanticReference, SemanticValue, StaticReferenceSelection, SymbolIds};

/// What a semantic value contains, in itself or in any value that it refers to.
///
/// The store finds this once, when it takes in a value. Everything that a value refers to is already there by then.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) struct Contents(u8);

impl Contents {
    /// A generic parameter, `Self`, a type member or an error in the type of the value.
    const UNRESOLVED: Self = Self(1);
    /// An array length or a constant generic argument that has no value yet.
    const UNEVALUATED: Self = Self(1 << 1);
    /// An argument of a call or a property of the target. The contract of a callable type may have them.
    const EXTERNAL: Self = Self(1 << 2);
    /// Something that a generic substitution can replace.
    const GENERIC: Self = Self(1 << 3);
    /// `Self`, a type member or a constant, which normalization can replace.
    const NORMALIZABLE: Self = Self(1 << 4);
    /// The type of something that has an error.
    const ERROR: Self = Self(1 << 5);

    pub(super) const fn is_concrete(self) -> bool {
        !self.has(Self::UNRESOLVED.and(Self::UNEVALUATED))
    }

    pub(super) const fn is_closed(self) -> bool {
        !self.has(Self::UNRESOLVED.and(Self::EXTERNAL))
    }

    pub(super) const fn is_generic(self) -> bool {
        self.has(Self::GENERIC)
    }

    pub(super) const fn is_normal(self) -> bool {
        !self.has(Self::NORMALIZABLE)
    }

    pub(super) const fn has_error(self) -> bool {
        self.has(Self::ERROR)
    }

    const fn has(self, any: Self) -> bool {
        self.0 & any.0 != 0
    }

    const fn and(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    const fn without(self, other: Self) -> Self {
        Self(self.0 & !other.0)
    }

    fn and_if(self, condition: bool, other: Self) -> Self {
        if condition {
            self.and(other)
        } else {
            self
        }
    }
}

/// Finds the contents of a new value from those of the values that it refers to.
#[derive(Clone, Copy)]
pub(super) struct ContentsOf<'a> {
    pub(super) tables: &'a SemanticTables,
    pub(super) store: SemanticValueStoreId,
}

impl ContentsOf<'_> {
    pub(super) fn ty(self, data: &TypeData) -> Contents {
        let contents = self.references(data);

        match data {
            TypeData::Error => contents.and(Contents::UNRESOLVED).and(Contents::ERROR),
            TypeData::TypeParameter(_) => contents.and(Contents::UNRESOLVED).and(Contents::GENERIC),
            TypeData::ContextualSelf(_) => contents
                .and(Contents::UNRESOLVED)
                .and(Contents::GENERIC)
                .and(Contents::NORMALIZABLE),
            TypeData::TypeValuedMemberProjection { .. } => {
                contents.and(Contents::UNRESOLVED).and(Contents::NORMALIZABLE)
            }
            TypeData::Array { length, .. } => {
                contents.and_if(!self.is_evaluated_length(*length), Contents::UNEVALUATED)
            }
            TypeData::Callable(_) => contents.without(Contents::EXTERNAL),
            _ => contents,
        }
    }

    pub(super) fn constant_value(self, data: &ConstantValueData) -> Contents {
        let ty = self.reference(SemanticReference::Type(data.ty()));

        // Only the type says whether a value is resolved. Its parts have the types that this type gives them.
        ty.and_if(matches!(data.kind(), ConstantValueKind::Error), Contents::UNRESOLVED)
            .and_if(self.references(data).is_generic(), Contents::GENERIC)
            .and(Contents::NORMALIZABLE)
    }

    pub(super) fn constant_term(self, data: &ConstantTermData) -> Contents {
        let contents = self.references(data).and(Contents::NORMALIZABLE);

        match data {
            ConstantTermData::Parameter(_) => contents.and(Contents::UNRESOLVED).and(Contents::GENERIC),
            ConstantTermData::CallableArgument(_) | ConstantTermData::TargetProperty(_) => {
                contents.and(Contents::EXTERNAL)
            }
            _ => contents,
        }
    }

    pub(super) fn substitution(self, data: &GenericSubstitutionData) -> Contents {
        let arguments = data.bindings().iter().map(|binding| match binding.argument() {
            GenericArgument::Type(ty) => self.reference(SemanticReference::Type(ty)),
            GenericArgument::Constant(term) => {
                let is_value = matches!(self.tables.constant_terms.get(self.store, term), ConstantTermData::Value(_));

                self.reference(SemanticReference::ConstantTerm(term))
                    .and_if(!is_value, Contents::UNEVALUATED)
            }
        });

        // Another substitution also reaches the type that `Self` stands for, and can replace the implementations that
        // were chosen for constraints.
        let is_generic = self.references(data).is_generic() || !data.choices().is_empty();

        let trait_self = data
            .contextual_self()
            .map(|(_, subject)| self.reference(SemanticReference::Type(subject)));

        arguments
            .chain(trait_self)
            .fold(Contents::default(), Contents::and)
            .and_if(is_generic, Contents::GENERIC)
    }

    pub(super) fn static_reference(self, data: &StaticReferenceSelection) -> Contents {
        // Substitution closes a reference that is open.
        self.references(data)
            .and_if(data.closed_instance().is_none(), Contents::GENERIC)
    }

    pub(super) fn references(self, data: &impl SemanticValue<SymbolIds>) -> Contents {
        let mut contents = Contents::default();

        data.references(|reference| contents = contents.and(self.reference(reference)));

        contents
    }

    pub(super) fn reference(self, reference: SemanticReference) -> Contents {
        let Self { tables, store } = self;

        match reference {
            SemanticReference::Type(id) => tables.types.contents(store, id),
            SemanticReference::ConstantValue(id) => tables.constant_values.contents(store, id),
            SemanticReference::ConstantTerm(id) => tables.constant_terms.contents(store, id),
            SemanticReference::Substitution(id) => tables.substitutions.contents(store, id),
            SemanticReference::TraitApplication(id) => tables.trait_applications.contents(store, id),
            SemanticReference::CallableInstance(id) => tables.callable_instances.contents(store, id),
            SemanticReference::ImplementationInstance(id) => tables.implementation_instances.contents(store, id),
            SemanticReference::ImplementationRequirement(id) => self
                .reference(SemanticReference::Type(id.subject()))
                .and(self.reference(SemanticReference::TraitApplication(id.trait_application()))),
            SemanticReference::StaticReference(id) => tables.statics.contents(store, id),
            SemanticReference::Symbol(_) => Contents::default(),
        }
    }

    fn is_evaluated_length(self, mut length: ConstantTermId) -> bool {
        loop {
            match self.tables.constant_terms.get(self.store, length) {
                ConstantTermData::IntegerLiteral { .. } | ConstantTermData::Value(_) => return true,
                ConstantTermData::Typed { term, .. } => length = *term,
                _ => return false,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::value::ConstantTermData;
    use crate::{
        GenericArgument, GenericConstParameterSymbolId, GenericOwnerId, GenericParameterSymbolId,
        GenericSubstitutionData, GenericTypeParameterSymbolId, IntegerConstant, SelfTypeContext, SemanticValueStore,
        StructSymbolId, SymbolId, TargetSizedIntegerType, TraitSymbolId, TypeData,
    };

    #[test]
    fn normalization_and_substitution_need_only_the_parts_that_they_replace() {
        let store = SemanticValueStore::try_new().expect("test values initialize");
        let intern = |data| store.intern_type(data).expect("a test type interns");
        let term = |data| store.intern_constant_term(data).expect("a test term interns");

        let parameter = GenericTypeParameterSymbolId::from_symbol_id(SymbolId::new(1));
        let count = GenericConstParameterSymbolId::from_symbol_id(SymbolId::new(2));

        let unit = intern(TypeData::tuple([]));
        let open = intern(TypeData::TypeParameter(parameter));

        let own = intern(TypeData::ContextualSelf(SelfTypeContext::Trait(TraitSymbolId::from_symbol_id(
            SymbolId::new(3),
        ))));

        let two = term(ConstantTermData::IntegerLiteral {
            ty: TargetSizedIntegerType::Usize,
            value: IntegerConstant::from_u64(2),
        });

        let array = |element, length| TypeData::Array { element, length };

        // The type, whether it is concrete, whether it is normal, and what a substitution makes of it.
        let cases = [
            (unit, true, true, unit),
            (open, false, true, unit),
            (own, false, false, own),
            (intern(array(unit, two)), true, false, intern(array(unit, two))),
            (
                intern(array(unit, term(ConstantTermData::Parameter(count)))),
                false,
                false,
                intern(array(unit, two)),
            ),
        ];

        let owner = StructSymbolId::from_symbol_id(SymbolId::new(4)).into();

        let substitution = GenericSubstitutionData::try_new(
            GenericOwnerId::try_new(owner).expect("a struct can have generic parameters"),
            [
                GenericParameterSymbolId::Type(parameter),
                GenericParameterSymbolId::Const(count),
            ],
            [GenericArgument::Type(unit), GenericArgument::Constant(two)],
        )
        .expect("the arguments match their parameters");

        let substitution = store
            .intern_generic_substitution(substitution)
            .expect("a test substitution interns");

        for (ty, is_concrete, is_normal, substituted) in cases {
            for (ty, substituted) in [
                (ty, substituted),
                (intern(TypeData::Slice(ty)), intern(TypeData::Slice(substituted))),
            ] {
                assert_eq!(store.type_is_concrete(ty), is_concrete);
                assert_eq!(store.type_is_normal(ty), is_normal);

                assert_eq!(
                    store.substitute_type(ty, substitution).expect("the test substitution applies"),
                    substituted
                );
            }
        }
    }

    #[test]
    fn a_type_has_the_errors_of_its_parts() {
        let store = SemanticValueStore::try_new().expect("test values initialize");
        let intern = |data| store.intern_type(data).expect("a test type interns");

        let unit = intern(TypeData::tuple([]));
        let error = intern(TypeData::Error);

        assert!(store.type_has_error(error));
        assert!(store.type_has_error(intern(TypeData::tuple([unit, intern(TypeData::Slice(error))]))));
        assert!(!store.type_has_error(intern(TypeData::tuple([unit]))));
    }

    #[test]
    fn substitution_reaches_the_type_that_self_stands_for() {
        let store = SemanticValueStore::try_new().expect("test values initialize");
        let intern = |data| store.intern_type(data).expect("a test type interns");

        let substitution = |data| store.intern_generic_substitution(data).expect("a test substitution interns");

        let parameter = GenericTypeParameterSymbolId::from_symbol_id(SymbolId::new(1));
        let definition = TraitSymbolId::from_symbol_id(SymbolId::new(2));
        let owner = StructSymbolId::from_symbol_id(SymbolId::new(3)).into();

        let unit = intern(TypeData::tuple([]));
        let open = intern(TypeData::TypeParameter(parameter));

        let with_self = |subject| {
            let owner = GenericOwnerId::try_new(definition.into()).expect("a trait can have generic parameters");

            let data = GenericSubstitutionData::try_new(owner, [], [])
                .expect("no arguments match no parameters")
                .with_contextual_self(SelfTypeContext::Trait(definition), subject);

            substitution(data)
        };

        let outer = GenericSubstitutionData::try_new(
            GenericOwnerId::try_new(owner).expect("a struct can have generic parameters"),
            [GenericParameterSymbolId::Type(parameter)],
            [GenericArgument::Type(unit)],
        )
        .expect("the argument matches its parameter");

        let composed = store
            .substitute_generic_substitution(with_self(open), substitution(outer))
            .expect("the test substitution applies");

        assert_eq!(composed, with_self(unit));
    }
}
