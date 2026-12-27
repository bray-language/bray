use std::collections::{BTreeMap, BTreeSet};

use bray_symbols::{
    CallableParameterData, ConstantTermData, ConstantTermId, GenericArgument, GenericConstParameterSymbolId,
    GenericDeclarationTemplate, GenericOwnerId, GenericParameterSymbolId, GenericSubstitutionData,
    GenericSubstitutionId, GenericTypeParameterSymbolId, SemanticReference, SemanticValueStore,
    SemanticValueStoreError, TraitApplicationId, TypeData, TypeId,
};

use super::named_parameters;

pub(in crate::compilation::overlap) struct SemanticUnifier<'values> {
    parameters: BTreeSet<GenericParameterSymbolId>,
    type_bindings: BTreeMap<GenericTypeParameterSymbolId, TypeId>,
    constant_bindings: BTreeMap<GenericConstParameterSymbolId, ConstantTermId>,
    /// What the members of open types stand for, in the order in which that was found.
    member_bindings: Vec<(TypeId, TypeId)>,
    pub(super) values: &'values SemanticValueStore,
}

impl<'values> SemanticUnifier<'values> {
    pub(in crate::compilation::overlap) fn new(
        left: &[GenericParameterSymbolId],
        right: &[GenericParameterSymbolId],
        values: &'values SemanticValueStore,
    ) -> Self {
        Self {
            parameters: left.iter().chain(right).copied().collect(),
            type_bindings: BTreeMap::new(),
            constant_bindings: BTreeMap::new(),
            member_bindings: Vec::new(),
            values,
        }
    }

    /// Returns whether two types can be equal in addition to everything that was found before. Every generic parameter
    /// that they name can stand for any type or constant.
    pub(in crate::compilation::overlap) fn types_may_be_equal(&mut self, left: TypeId, right: TypeId) -> bool {
        self.parameters.extend(named_parameters(
            [
                SemanticReference::Type(left),
                SemanticReference::Type(right),
            ],
            self.values,
        ));

        self.types_may_overlap(left, right)
    }

    pub(in crate::compilation::overlap) fn types_may_overlap(&mut self, left: TypeId, right: TypeId) -> bool {
        let left = self.followed_type(left);
        let right = self.followed_type(right);

        if left == right {
            return true;
        }

        if let Some(parameter) = self.header_type_parameter(left) {
            return self.bind_type_parameter(parameter, right);
        }

        if let Some(parameter) = self.header_type_parameter(right) {
            return self.bind_type_parameter(parameter, left);
        }

        let left_data = self.values.type_data(left);
        let right_data = self.values.type_data(right);

        match (left_data, right_data) {
            (TypeData::Error, _) | (_, TypeData::Error) => false,
            (
                TypeData::Named {
                    definition: left_definition,
                    substitution: left_substitution,
                },
                TypeData::Named {
                    definition: right_definition,
                    substitution: right_substitution,
                },
            ) => {
                if left_definition != right_definition {
                    return false;
                }

                self.substitutions_may_overlap(*left_substitution, *right_substitution)
            }
            // A trait's own `Self` can be any type.
            (TypeData::ContextualSelf(_), _) | (_, TypeData::ContextualSelf(_)) => true,
            // A member of an open type can be any type, but only one.
            (TypeData::TypeValuedMemberProjection { .. }, _) => self.bind_member(left, right),
            (_, TypeData::TypeValuedMemberProjection { .. }) => self.bind_member(right, left),
            (TypeData::Tuple(left), TypeData::Tuple(right)) => self.type_lists_may_overlap(left, right),
            (
                TypeData::Array { element: left_element, length: left_length },
                TypeData::Array { element: right_element, length: right_length },
            ) => {
                if !self.types_may_overlap(*left_element, *right_element) {
                    return false;
                }

                self.constants_may_overlap(*left_length, *right_length)
            }
            (TypeData::Slice(left), TypeData::Slice(right))
            | (TypeData::Generator(left), TypeData::Generator(right))
            | (TypeData::Nullable(left), TypeData::Nullable(right)) => self.types_may_overlap(*left, *right),
            (
                TypeData::Borrow { kind: left_kind, target: left_target },
                TypeData::Borrow { kind: right_kind, target: right_target },
            ) => {
                if left_kind != right_kind {
                    return false;
                }

                self.types_may_overlap(*left_target, *right_target)
            }
            (TypeData::TraitView(left), TypeData::TraitView(right)) => {
                self.trait_applications_may_overlap(*left, *right)
            }
            (
                TypeData::OwnedIndirection { storage: left_storage, target: left_target },
                TypeData::OwnedIndirection { storage: right_storage, target: right_target },
            ) => {
                if !self.types_may_overlap(*left_storage, *right_storage) {
                    return false;
                }

                self.types_may_overlap(*left_target, *right_target)
            }
            (TypeData::Callable(left), TypeData::Callable(right)) => self.callables_may_overlap(left, right),
            _ => false,
        }
    }

    pub(in crate::compilation::overlap) fn bind_type_parameter(
        &mut self,
        parameter: GenericTypeParameterSymbolId,
        value: TypeId,
    ) -> bool {
        if self.contains(value, |ty| *self.values.type_data(ty) == TypeData::TypeParameter(parameter)) {
            return false;
        }

        self.type_bindings.insert(parameter, value);

        true
    }

    fn bind_member(&mut self, member: TypeId, value: TypeId) -> bool {
        if self.contains(value, |ty| self.is_same_type(ty, member)) {
            return false;
        }

        self.member_bindings.push((member, value));

        true
    }

    /// Whether two types are known to be equal whatever the open parameters stand for. Of the types that contain others,
    /// only borrows and members are compared by what they contain.
    fn is_same_type(&self, mut left: TypeId, mut right: TypeId) -> bool {
        let mut visited = BTreeSet::new();

        loop {
            left = self.followed_parameter(left);
            right = self.followed_parameter(right);

            if left == right {
                return true;
            }

            // A parameter can stand for a member of itself, which leads back to the same types.
            if !visited.insert((left, right)) {
                return false;
            }

            (left, right) = match (self.values.type_data(left), self.values.type_data(right)) {
                (
                    TypeData::Borrow { kind: left_kind, target: left_target },
                    TypeData::Borrow { kind: right_kind, target: right_target },
                ) if left_kind == right_kind => (*left_target, *right_target),
                (
                    TypeData::TypeValuedMemberProjection {
                        subject: left_subject,
                        application: left_application,
                        member: left_member,
                    },
                    TypeData::TypeValuedMemberProjection {
                        subject: right_subject,
                        application: right_application,
                        member: right_member,
                    },
                ) if left_member == right_member && left_application == right_application => {
                    (*left_subject, *right_subject)
                }
                _ => return false,
            };
        }
    }

    /// Returns the substitution of a declaration's parameters that the unification found. A parameter stands for
    /// itself when the unification left it open or bound it to a constant that still names parameters.
    pub(in crate::compilation::overlap) fn substitution(
        &self,
        generic: &GenericDeclarationTemplate,
    ) -> Result<GenericSubstitutionId, SemanticValueStoreError> {
        let mut resolved = BTreeMap::new();
        let mut arguments = Vec::with_capacity(generic.parameters().len());

        for parameter in generic.parameters() {
            arguments.push(match self.resolved_argument(*parameter, generic.owner(), &mut resolved)? {
                Some(argument) => argument,
                None => self.values.intern_generic_parameter_argument(*parameter)?,
            });
        }

        let data = GenericSubstitutionData::try_new(generic.owner(), generic.parameters().iter().copied(), arguments)
            .expect("a unified implementation header binds each parameter to an argument of its kind");

        self.values.intern_generic_substitution(data)
    }

    /// Returns the type that a type stands for: the end of its bindings when it is a parameter or a member of an open
    /// type, or else itself.
    ///
    /// Only the end of a chain gets a binding, so types never stand for each other in a circle.
    pub(super) fn followed_type(&self, ty: TypeId) -> TypeId {
        let mut ty = self.followed_parameter(ty);

        while let Some(bound) = self.bound_member(ty) {
            ty = self.followed_parameter(bound);
        }

        ty
    }

    fn bound_member(&self, ty: TypeId) -> Option<TypeId> {
        if !matches!(self.values.type_data(ty), TypeData::TypeValuedMemberProjection { .. }) {
            return None;
        }

        self.member_bindings
            .iter()
            .find(|(member, _)| self.is_same_type(*member, ty))
            .map(|(_, bound)| *bound)
    }

    fn followed_parameter(&self, mut ty: TypeId) -> TypeId {
        while let Some(bound) = self
            .header_type_parameter(ty)
            .and_then(|parameter| self.type_bindings.get(&parameter))
        {
            ty = *bound;
        }

        ty
    }

    /// Returns the constant that a constant stands for, as `followed_type` does for a type.
    fn followed_constant(&self, mut term: ConstantTermId) -> ConstantTermId {
        while let Some(bound) = self
            .header_const_parameter(term)
            .and_then(|parameter| self.constant_bindings.get(&parameter))
        {
            term = *bound;
        }

        term
    }

    /// Returns the argument that a parameter stands for, with the known parameters inside it replaced, or nothing when
    /// the parameter stays open. `resolved` keeps the result of each parameter.
    fn resolved_argument(
        &self,
        parameter: GenericParameterSymbolId,
        owner: GenericOwnerId,
        resolved: &mut BTreeMap<GenericParameterSymbolId, Option<GenericArgument>>,
    ) -> Result<Option<GenericArgument>, SemanticValueStoreError> {
        if let Some(argument) = resolved.get(&parameter) {
            return Ok(*argument);
        }

        // A parameter that a member inside its own binding names stays open there.
        resolved.insert(parameter, None);

        let Some(bound) = self.bound_argument(parameter) else {
            return Ok(None);
        };

        let mut parameters = Vec::new();
        let mut arguments = Vec::new();

        for named in named_parameters([argument_reference(bound)], self.values) {
            if let Some(argument) = self.resolved_argument(named, owner, resolved)? {
                parameters.push(named);
                arguments.push(argument);
            }
        }

        let known = GenericSubstitutionData::try_new(owner, parameters, arguments)
            .expect("a resolved parameter has an argument of its kind");

        let known = self.values.intern_generic_substitution(known)?;

        let argument = match bound {
            GenericArgument::Type(ty) => GenericArgument::Type(self.values.substitute_type(ty, known)?),
            GenericArgument::Constant(term) => {
                GenericArgument::Constant(self.values.substitute_constant_term(term, known)?)
            }
        };

        let open = match argument {
            GenericArgument::Type(ty) => self.header_type_parameter(ty).is_some(),
            GenericArgument::Constant(_) => named_parameters([argument_reference(argument)], self.values)
                .iter()
                .any(|parameter| self.parameters.contains(parameter)),
        };

        let argument = (!open).then_some(argument);

        resolved.insert(parameter, argument);

        Ok(argument)
    }

    /// Returns the end of a parameter's bindings, or nothing when it has none.
    fn bound_argument(&self, parameter: GenericParameterSymbolId) -> Option<GenericArgument> {
        match parameter {
            GenericParameterSymbolId::Type(parameter) => self
                .type_bindings
                .get(&parameter)
                .map(|bound| GenericArgument::Type(self.followed_type(*bound))),
            GenericParameterSymbolId::Const(parameter) => self
                .constant_bindings
                .get(&parameter)
                .map(|bound| GenericArgument::Constant(self.followed_constant(*bound))),
        }
    }

    fn header_type_parameter(&self, ty: TypeId) -> Option<GenericTypeParameterSymbolId> {
        let ty = self.values.type_data(ty);

        match ty {
            TypeData::TypeParameter(parameter)
                if self.parameters.contains(&GenericParameterSymbolId::Type(*parameter)) =>
            {
                Some(*parameter)
            }
            _ => None,
        }
    }

    pub(in crate::compilation::overlap) fn trait_applications_may_overlap(
        &mut self,
        left: TraitApplicationId,
        right: TraitApplicationId,
    ) -> bool {
        let left = self.values.trait_application_data(left);
        let right = self.values.trait_application_data(right);

        if left.definition() != right.definition() {
            return false;
        }

        self.substitutions_may_overlap(left.substitution(), right.substitution())
    }

    fn substitutions_may_overlap(
        &mut self,
        left: bray_symbols::GenericSubstitutionId,
        right: bray_symbols::GenericSubstitutionId,
    ) -> bool {
        let left = self.values.generic_substitution_data(left);
        let right = self.values.generic_substitution_data(right);

        if left.owner() != right.owner() || left.bindings().len() != right.bindings().len() {
            return false;
        }

        for (left, right) in left.bindings().iter().zip(right.bindings()) {
            if left.parameter() != right.parameter() || !self.arguments_may_overlap(left.argument(), right.argument()) {
                return false;
            }
        }

        true
    }

    fn arguments_may_overlap(&mut self, left: GenericArgument, right: GenericArgument) -> bool {
        match (left, right) {
            (GenericArgument::Type(left), GenericArgument::Type(right)) => self.types_may_overlap(left, right),
            (GenericArgument::Constant(left), GenericArgument::Constant(right)) => {
                self.constants_may_overlap(left, right)
            }
            _ => false,
        }
    }

    fn type_lists_may_overlap(&mut self, left: &[TypeId], right: &[TypeId]) -> bool {
        if left.len() != right.len() {
            return false;
        }

        for (left, right) in left.iter().zip(right) {
            if !self.types_may_overlap(*left, *right) {
                return false;
            }
        }

        true
    }

    fn constants_may_overlap(&mut self, left: ConstantTermId, right: ConstantTermId) -> bool {
        let left = self.followed_constant(left);
        let right = self.followed_constant(right);

        if left == right {
            return true;
        }

        // An expression of the parameter itself, such as `N / 2`, can have the value of the parameter.
        if let Some(parameter) = self.header_const_parameter(left) {
            self.constant_bindings.insert(parameter, right);

            return true;
        }

        if let Some(parameter) = self.header_const_parameter(right) {
            self.constant_bindings.insert(parameter, left);

            return true;
        }

        let left_integer = self.values.constant_term_integer(left);
        let right_integer = self.values.constant_term_integer(right);

        let left = self.values.constant_term_data(left);
        let right = self.values.constant_term_data(right);

        match (left, right) {
            (ConstantTermData::Value(left), ConstantTermData::Value(right)) => left == right,
            (ConstantTermData::Parameter(left), ConstantTermData::Parameter(right)) => left == right,
            _ => match (left_integer, right_integer) {
                // The length of an array type is a literal, and a generic argument is a value.
                (Some(left), Some(right)) => left == right,
                _ => true,
            },
        }
    }

    fn header_const_parameter(&self, term: ConstantTermId) -> Option<GenericConstParameterSymbolId> {
        let term = self.values.constant_term_data(term);

        match term {
            ConstantTermData::Parameter(parameter)
                if self.parameters.contains(&GenericParameterSymbolId::Const(*parameter)) =>
            {
                Some(*parameter)
            }
            _ => None,
        }
    }

    fn callables_may_overlap(
        &mut self,
        left: &bray_symbols::CallableTypeData,
        right: &bray_symbols::CallableTypeData,
    ) -> bool {
        if left.constness() != right.constness()
            || left.execution() != right.execution()
            || left.trust() != right.trust()
            || left.abi() != right.abi()
            || left.is_variadic() != right.is_variadic()
            || left.parameters().len() != right.parameters().len()
        {
            return false;
        }

        for (left, right) in left.parameters().iter().zip(right.parameters()) {
            if !self.callable_parameters_may_overlap(left, right) {
                return false;
            }
        }

        self.types_may_overlap(left.result(), right.result())
    }

    fn callable_parameters_may_overlap(&mut self, left: &CallableParameterData, right: &CallableParameterData) -> bool {
        if left.name() != right.name() || left.position() != right.position() || left.mode() != right.mode() {
            return false;
        }

        self.types_may_overlap(left.ty(), right.ty())
    }
}

fn argument_reference(argument: GenericArgument) -> SemanticReference {
    match argument {
        GenericArgument::Type(ty) => SemanticReference::Type(ty),
        GenericArgument::Constant(term) => SemanticReference::ConstantTerm(term),
    }
}
