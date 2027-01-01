use std::collections::{BTreeMap, BTreeSet};

use bray_declarations::SyntaxAnchor;

use crate::collection::{SymbolPositions, SymbolTable};
use crate::{
    AnySymbolId, CallableContractSymbolId, CallableOverloadSymbolId, CallableParameterSymbolId, CallablePosition,
    CallableSymbolId, ConstantSymbolId, ConstructorSymbolId, DestructorSymbolId, FinalizerSymbolId, FunctionSymbolId,
    GenericConstParameterSymbolId, GenericOwnerId, GenericTypeParameterSymbolId, ImplementationOverloadSymbolId,
    InherentImplementationSymbolId, InherentTypeMemberSymbolId, NamedTraitImplementationSymbolId,
    PredicateDefinitionSymbolId, PredicateParameterSymbolId, PredicateSymbolId, ReceiverParameterSymbolId,
    ScopeEnterSymbolId, ScopeExitSymbolId, StaticSymbolId, StructFieldSymbolId, StructSymbolId,
    TraitCallableFulfillmentSymbolId, TraitCallableMemberSymbolId, TraitConstantFulfillmentSymbolId,
    TraitConstantMemberSymbolId, TraitDestructorRequirementSymbolId, TraitFinalizerRequirementSymbolId,
    TraitPredicateFulfillmentSymbolId, TraitPredicateMemberSymbolId, TraitScopeEnterFulfillmentSymbolId,
    TraitScopeEnterRequirementSymbolId, TraitScopeExitFulfillmentSymbolId, TraitScopeExitRequirementSymbolId,
    TraitSymbolId, TraitTypeFulfillmentSymbolId, TraitTypeMemberSymbolId, TrustedCapabilitySymbolId,
    TypeCallableMemberSymbolId, UnionPayloadDefaultProviderSymbolId, UnionPayloadFieldSymbolId, UnionSymbolId,
    UnionVariantSymbolId, UnnamedTraitImplementationSymbolId,
};

/// Describes whether a member has a runtime default.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum RuntimeDefaultPresence {
    /// The member has no default.
    Absent,
    /// A complete default expression was written, or an imported interface records a default.
    Present,
    /// Default syntax exists but contains parser recovery.
    Recovered,
}

#[derive(Clone, Debug, Default, Eq, Hash, PartialEq)]
pub(crate) struct LeafRelationships;

#[derive(Clone, Debug, Default, Eq, Hash, PartialEq)]
pub(crate) struct GenericRelationships {
    pub(crate) type_parameters: Box<[GenericTypeParameterSymbolId]>,
    pub(crate) const_parameters: Box<[GenericConstParameterSymbolId]>,
}

#[derive(Clone, Debug, Default, Eq, Hash, PartialEq)]
pub(crate) struct CallableRelationships {
    pub(crate) generics: GenericRelationships,
    pub(crate) receiver: Option<ReceiverParameterSymbolId>,
    pub(crate) parameters: Box<[CallableParameterSymbolId]>,
}

#[derive(Clone, Debug, Default, Eq, Hash, PartialEq)]
pub(crate) struct PredicateRelationships {
    pub(crate) generics: GenericRelationships,
    pub(crate) parameters: Box<[PredicateParameterSymbolId]>,
}

#[derive(Clone, Debug, Default, Eq, Hash, PartialEq)]
pub(crate) struct StructRelationships {
    pub(crate) generics: GenericRelationships,
    pub(crate) fields: Box<[StructFieldSymbolId]>,
    pub(crate) constructors: Box<[ConstructorSymbolId]>,
    pub(crate) finalizers: Box<[FinalizerSymbolId]>,
    pub(crate) destructors: Box<[DestructorSymbolId]>,
    pub(crate) scope_enters: Box<[ScopeEnterSymbolId]>,
    pub(crate) scope_exits: Box<[ScopeExitSymbolId]>,
    pub(crate) callables: Box<[TypeCallableMemberSymbolId]>,
    pub(crate) constants: Box<[ConstantSymbolId]>,
    pub(crate) predicates: Box<[PredicateSymbolId]>,
    pub(crate) type_members: Box<[InherentTypeMemberSymbolId]>,
    pub(crate) overloads: Box<[CallableOverloadSymbolId]>,
}

#[derive(Clone, Debug, Default, Eq, Hash, PartialEq)]
pub(crate) struct UnionRelationships {
    pub(crate) generics: GenericRelationships,
    pub(crate) variants: Box<[UnionVariantSymbolId]>,
    pub(crate) constructors: Box<[ConstructorSymbolId]>,
    pub(crate) finalizers: Box<[FinalizerSymbolId]>,
    pub(crate) destructors: Box<[DestructorSymbolId]>,
    pub(crate) scope_enters: Box<[ScopeEnterSymbolId]>,
    pub(crate) scope_exits: Box<[ScopeExitSymbolId]>,
    pub(crate) callables: Box<[TypeCallableMemberSymbolId]>,
    pub(crate) constants: Box<[ConstantSymbolId]>,
    pub(crate) predicates: Box<[PredicateSymbolId]>,
    pub(crate) type_members: Box<[InherentTypeMemberSymbolId]>,
    pub(crate) overloads: Box<[CallableOverloadSymbolId]>,
}

#[derive(Clone, Debug, Default, Eq, Hash, PartialEq)]
pub(crate) struct TraitRelationships {
    pub(crate) generics: GenericRelationships,
    pub(crate) callables: Box<[TraitCallableMemberSymbolId]>,
    pub(crate) constants: Box<[TraitConstantMemberSymbolId]>,
    pub(crate) types: Box<[TraitTypeMemberSymbolId]>,
    pub(crate) predicates: Box<[TraitPredicateMemberSymbolId]>,
    pub(crate) finalizers: Box<[TraitFinalizerRequirementSymbolId]>,
    pub(crate) destructors: Box<[TraitDestructorRequirementSymbolId]>,
    pub(crate) scope_enters: Box<[TraitScopeEnterRequirementSymbolId]>,
    pub(crate) scope_exits: Box<[TraitScopeExitRequirementSymbolId]>,
}

#[derive(Clone, Debug, Default, Eq, Hash, PartialEq)]
pub(crate) struct ImplementationRelationships {
    pub(crate) generics: GenericRelationships,
    pub(crate) callables: Box<[TypeCallableMemberSymbolId]>,
    pub(crate) trait_callables: Box<[TraitCallableFulfillmentSymbolId]>,
    pub(crate) constants: Box<[ConstantSymbolId]>,
    pub(crate) trait_constants: Box<[TraitConstantFulfillmentSymbolId]>,
    pub(crate) predicates: Box<[PredicateSymbolId]>,
    pub(crate) trait_predicates: Box<[TraitPredicateFulfillmentSymbolId]>,
    pub(crate) types: Box<[InherentTypeMemberSymbolId]>,
    pub(crate) trait_types: Box<[TraitTypeFulfillmentSymbolId]>,
    pub(crate) constructors: Box<[ConstructorSymbolId]>,
    pub(crate) finalizers: Box<[FinalizerSymbolId]>,
    pub(crate) destructors: Box<[DestructorSymbolId]>,
    pub(crate) scope_enters: Box<[ScopeEnterSymbolId]>,
    pub(crate) scope_exits: Box<[ScopeExitSymbolId]>,
    pub(crate) trait_scope_enters: Box<[TraitScopeEnterFulfillmentSymbolId]>,
    pub(crate) trait_scope_exits: Box<[TraitScopeExitFulfillmentSymbolId]>,
    pub(crate) overloads: Box<[CallableOverloadSymbolId]>,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(crate) struct VariantRelationships {
    pub(crate) owner: UnionSymbolId,
    pub(crate) payload_fields: Box<[UnionPayloadFieldSymbolId]>,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(crate) struct CallableParameterRelationships {
    pub(crate) owner: CallableSymbolId,
    pub(crate) ordinal: u32,
    pub(crate) default_presence: RuntimeDefaultPresence,
    pub(crate) default_provider: Option<crate::CallableParameterDefaultProviderSymbolId>,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(crate) struct PredicateParameterRelationships {
    pub(crate) owner: PredicateDefinitionSymbolId,
    pub(crate) ordinal: u32,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(crate) struct GenericParameterRelationships {
    pub(crate) owner: GenericOwnerId,
    pub(crate) ordinal: u32,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(crate) struct StructFieldRelationships {
    pub(crate) owner: StructSymbolId,
    pub(crate) ordinal: u32,
    pub(crate) allows_mutation: bool,
    pub(crate) default_presence: RuntimeDefaultPresence,
    pub(crate) default_provider: Option<crate::StructFieldDefaultProviderSymbolId>,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(crate) struct UnionPayloadFieldRelationships {
    pub(crate) owner: UnionVariantSymbolId,
    pub(crate) ordinal: u32,
    pub(crate) position: crate::CallablePosition,
    pub(crate) allows_mutation: bool,
    pub(crate) default_presence: RuntimeDefaultPresence,
    pub(crate) default_provider: Option<UnionPayloadDefaultProviderSymbolId>,
}

#[derive(Clone, Debug, Default, Eq, Hash, PartialEq)]
pub(crate) struct OverloadRelationships {
    pub(crate) arm_syntax: Box<[SyntaxAnchor]>,
    pub(crate) arms: Box<[AnySymbolId]>,
}

/// Relationships between the symbols of one provider.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct RelationshipIndex {
    symbols: SymbolTable<ContainedSymbols>,
    runtime_defaults: BTreeMap<AnySymbolId, SyntaxAnchor>,
    overload_arms: BTreeMap<AnySymbolId, Box<[SyntaxAnchor]>>,
    providers: BTreeMap<AnySymbolId, AnySymbolId>,
    mutable_members: BTreeSet<AnySymbolId>,
    positional_members: BTreeSet<AnySymbolId>,
}

/// What one symbol contains, and what contains it.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
struct ContainedSymbols {
    children: Option<(AnySymbolId, Vec<AnySymbolId>)>,
    owner: Option<AnySymbolId>,
}

/// Where the records of symbols find what the symbols contain and refer to.
pub(crate) trait RelationshipSource {
    /// Returns the symbols that a symbol contains, apart from the providers of defaults.
    fn members(&self, owner: AnySymbolId) -> impl Iterator<Item = AnySymbolId>;

    /// Returns the symbol that contains a symbol.
    fn owner(&self, member: AnySymbolId) -> Option<AnySymbolId>;

    fn allows_mutation(&self, field: AnySymbolId) -> bool;

    fn position(&self, field: AnySymbolId) -> CallablePosition;

    fn default_provider(&self, member: AnySymbolId) -> Option<AnySymbolId>;

    fn runtime_default(&self, member: AnySymbolId) -> RuntimeDefaultPresence;

    fn overload_arms(&self, overload: AnySymbolId) -> OverloadRelationships;
}

pub(crate) trait BuildRelationships<I>: Sized {
    fn build(id: I, source: &impl RelationshipSource) -> Option<Self>;
}

impl RelationshipIndex {
    pub(crate) fn new(positions: SymbolPositions) -> Self {
        Self {
            symbols: SymbolTable::new(positions),
            runtime_defaults: BTreeMap::new(),
            overload_arms: BTreeMap::new(),
            providers: BTreeMap::new(),
            mutable_members: BTreeSet::new(),
            positional_members: BTreeSet::new(),
        }
    }

    pub(crate) fn add_symbol(&mut self, id: AnySymbolId, owner: AnySymbolId) {
        let (_, children) = self
            .symbols
            .entry(owner.symbol_id())
            .children
            .get_or_insert_with(|| (owner, Vec::new()));

        children.push(id);

        let current = self.symbols.entry(id.symbol_id()).owner.get_or_insert(owner);

        *current = owner.min(*current);
    }

    /// Adds symbols behind the ones that the index has room for so far.
    pub(crate) fn extend_positions(&mut self, positions: SymbolPositions) {
        self.symbols.extend_positions(positions);
    }

    pub(crate) const fn positions(&self) -> &SymbolPositions {
        self.symbols.positions()
    }

    pub(crate) fn add_runtime_default(&mut self, owner: AnySymbolId, syntax: SyntaxAnchor) {
        self.runtime_defaults.insert(owner, syntax);
    }

    pub(crate) fn add_overload_arms(&mut self, owner: AnySymbolId, arms: Box<[SyntaxAnchor]>) {
        self.overload_arms.insert(owner, arms);
    }

    pub(crate) fn add_provider(&mut self, owner: AnySymbolId, provider: AnySymbolId) {
        self.providers.insert(owner, provider);
    }

    pub(crate) fn allow_mutation(&mut self, member: AnySymbolId) {
        self.mutable_members.insert(member);
    }

    pub(crate) fn allow_positional(&mut self, member: AnySymbolId) {
        self.positional_members.insert(member);
    }

    pub(crate) fn children(&self, owner: AnySymbolId) -> &[AnySymbolId] {
        self.symbols
            .get(owner.symbol_id())
            .and_then(|symbol| symbol.children.as_ref())
            .map_or(&[], |(_, children)| children.as_slice())
    }

    pub(crate) fn into_completion_children(self) -> BTreeMap<AnySymbolId, Box<[AnySymbolId]>> {
        let mut children: BTreeMap<_, _> = self.symbols.into_values().filter_map(|symbol| symbol.children).collect();

        for (owner, provider) in self.providers {
            children.entry(owner).or_default().push(provider);
        }

        children
            .into_iter()
            .map(|(owner, children)| (owner, children.into_boxed_slice()))
            .collect()
    }
}

impl RelationshipSource for RelationshipIndex {
    fn members(&self, owner: AnySymbolId) -> impl Iterator<Item = AnySymbolId> {
        self.children(owner).iter().copied()
    }

    fn owner(&self, member: AnySymbolId) -> Option<AnySymbolId> {
        self.symbols.get(member.symbol_id())?.owner
    }

    fn allows_mutation(&self, field: AnySymbolId) -> bool {
        self.mutable_members.contains(&field)
    }

    fn position(&self, field: AnySymbolId) -> CallablePosition {
        if self.positional_members.contains(&field) {
            CallablePosition::PositionalOrNamed
        } else {
            CallablePosition::NamedOnly
        }
    }

    fn default_provider(&self, member: AnySymbolId) -> Option<AnySymbolId> {
        self.providers.get(&member).copied()
    }

    fn runtime_default(&self, member: AnySymbolId) -> RuntimeDefaultPresence {
        match self.runtime_defaults.get(&member) {
            Some(syntax) if syntax.is_recovered() => RuntimeDefaultPresence::Recovered,
            Some(_) => RuntimeDefaultPresence::Present,
            None => RuntimeDefaultPresence::Absent,
        }
    }

    fn overload_arms(&self, overload: AnySymbolId) -> OverloadRelationships {
        OverloadRelationships {
            // The record owns its immutable source-order view independently of builder storage.
            arm_syntax: self.overload_arms.get(&overload).cloned().unwrap_or_default(),
            arms: Box::default(),
        }
    }
}

macro_rules! collect_children {
    ($index:expr, $owner:expr, $variant:ident) => {
        $index
            .members($owner)
            .filter_map(|child| match child {
                AnySymbolId::$variant(id) => Some(id),
                _ => None,
            })
            .collect::<Vec<_>>()
            .into_boxed_slice()
    };
}

impl GenericRelationships {
    pub(crate) fn new(owner: AnySymbolId, source: &impl RelationshipSource) -> Self {
        Self {
            type_parameters: collect_children!(source, owner, GenericTypeParameter),
            const_parameters: collect_children!(source, owner, GenericConstParameter),
        }
    }
}

impl CallableRelationships {
    pub(crate) fn new(owner: AnySymbolId, source: &impl RelationshipSource) -> Self {
        Self {
            generics: GenericRelationships::new(owner, source),
            receiver: collect_children!(source, owner, ReceiverParameter).first().copied(),
            parameters: collect_children!(source, owner, CallableParameter),
        }
    }
}

impl PredicateRelationships {
    pub(crate) fn new(owner: AnySymbolId, source: &impl RelationshipSource) -> Self {
        Self {
            generics: GenericRelationships::new(owner, source),
            parameters: collect_children!(source, owner, PredicateParameter),
        }
    }
}

impl StructRelationships {
    pub(crate) fn new(owner: AnySymbolId, source: &impl RelationshipSource) -> Self {
        Self {
            generics: GenericRelationships::new(owner, source),
            fields: collect_children!(source, owner, StructField),
            constructors: collect_children!(source, owner, Constructor),
            finalizers: collect_children!(source, owner, Finalizer),
            destructors: collect_children!(source, owner, Destructor),
            scope_enters: collect_children!(source, owner, ScopeEnter),
            scope_exits: collect_children!(source, owner, ScopeExit),
            callables: collect_children!(source, owner, TypeCallableMember),
            constants: collect_children!(source, owner, Constant),
            predicates: collect_children!(source, owner, Predicate),
            type_members: collect_children!(source, owner, InherentTypeMember),
            overloads: collect_children!(source, owner, CallableOverload),
        }
    }
}

impl UnionRelationships {
    pub(crate) fn new(owner: AnySymbolId, source: &impl RelationshipSource) -> Self {
        Self {
            generics: GenericRelationships::new(owner, source),
            variants: collect_children!(source, owner, UnionVariant),
            constructors: collect_children!(source, owner, Constructor),
            finalizers: collect_children!(source, owner, Finalizer),
            destructors: collect_children!(source, owner, Destructor),
            scope_enters: collect_children!(source, owner, ScopeEnter),
            scope_exits: collect_children!(source, owner, ScopeExit),
            callables: collect_children!(source, owner, TypeCallableMember),
            constants: collect_children!(source, owner, Constant),
            predicates: collect_children!(source, owner, Predicate),
            type_members: collect_children!(source, owner, InherentTypeMember),
            overloads: collect_children!(source, owner, CallableOverload),
        }
    }
}

impl TraitRelationships {
    pub(crate) fn new(owner: AnySymbolId, source: &impl RelationshipSource) -> Self {
        Self {
            generics: GenericRelationships::new(owner, source),
            callables: collect_children!(source, owner, TraitCallableMember),
            constants: collect_children!(source, owner, TraitConstantMember),
            types: collect_children!(source, owner, TraitTypeMember),
            predicates: collect_children!(source, owner, TraitPredicateMember),
            finalizers: collect_children!(source, owner, TraitFinalizerRequirement),
            destructors: collect_children!(source, owner, TraitDestructorRequirement),
            scope_enters: collect_children!(source, owner, TraitScopeEnterRequirement),
            scope_exits: collect_children!(source, owner, TraitScopeExitRequirement),
        }
    }
}

impl ImplementationRelationships {
    pub(crate) fn new(owner: AnySymbolId, source: &impl RelationshipSource) -> Self {
        Self {
            generics: GenericRelationships::new(owner, source),
            callables: collect_children!(source, owner, TypeCallableMember),
            trait_callables: collect_children!(source, owner, TraitCallableFulfillment),
            constants: collect_children!(source, owner, Constant),
            trait_constants: collect_children!(source, owner, TraitConstantFulfillment),
            predicates: collect_children!(source, owner, Predicate),
            trait_predicates: collect_children!(source, owner, TraitPredicateFulfillment),
            types: collect_children!(source, owner, InherentTypeMember),
            trait_types: collect_children!(source, owner, TraitTypeFulfillment),
            constructors: collect_children!(source, owner, Constructor),
            finalizers: collect_children!(source, owner, Finalizer),
            destructors: collect_children!(source, owner, Destructor),
            scope_enters: collect_children!(source, owner, ScopeEnter),
            scope_exits: collect_children!(source, owner, ScopeExit),
            trait_scope_enters: collect_children!(source, owner, TraitScopeEnterFulfillment),
            trait_scope_exits: collect_children!(source, owner, TraitScopeExitFulfillment),
            overloads: collect_children!(source, owner, CallableOverload),
        }
    }
}

impl VariantRelationships {
    pub(crate) fn new(owner: AnySymbolId, source: &impl RelationshipSource) -> Option<Self> {
        let AnySymbolId::Union(containing_union) = source.owner(owner)? else {
            return None;
        };

        Some(Self {
            owner: containing_union,
            payload_fields: collect_children!(source, owner, UnionPayloadField),
        })
    }
}

impl CallableParameterRelationships {
    pub(crate) fn new(id: CallableParameterSymbolId, source: &impl RelationshipSource) -> Option<Self> {
        let erased = AnySymbolId::from(id);

        let owner = source.owner(erased)?;

        Some(Self {
            owner: callable_owner(owner)?,
            ordinal: ordinal_within_kind(erased, source),
            default_presence: source.runtime_default(erased),
            default_provider: match source.default_provider(erased) {
                Some(AnySymbolId::CallableParameterDefaultProvider(provider)) => Some(provider),
                _ => None,
            },
        })
    }
}

impl PredicateParameterRelationships {
    pub(crate) fn new(id: PredicateParameterSymbolId, source: &impl RelationshipSource) -> Option<Self> {
        let erased = id.into();

        let owner = source.owner(erased)?;

        Some(Self {
            owner: predicate_owner(owner)?,
            ordinal: ordinal_within_kind(erased, source),
        })
    }
}

impl GenericParameterRelationships {
    fn new(id: AnySymbolId, source: &impl RelationshipSource) -> Option<Self> {
        let owner = source.owner(id)?;

        Some(Self {
            owner: GenericOwnerId::try_new(owner)?,
            ordinal: ordinal_within_generic_parameters(id, source),
        })
    }
}

impl StructFieldRelationships {
    pub(crate) fn new(id: StructFieldSymbolId, source: &impl RelationshipSource) -> Option<Self> {
        let erased = id.into();

        let owner = source.owner(erased)?;

        let AnySymbolId::Struct(owner) = owner else {
            return None;
        };

        Some(Self {
            owner,
            ordinal: ordinal_within_kind(erased, source),
            allows_mutation: source.allows_mutation(erased),
            default_presence: source.runtime_default(erased),
            default_provider: match source.default_provider(erased) {
                Some(AnySymbolId::StructFieldDefaultProvider(provider)) => Some(provider),
                _ => None,
            },
        })
    }
}

impl UnionPayloadFieldRelationships {
    pub(crate) fn new(id: UnionPayloadFieldSymbolId, source: &impl RelationshipSource) -> Option<Self> {
        let erased = id.into();

        let owner = source.owner(erased)?;

        let AnySymbolId::UnionVariant(owner) = owner else {
            return None;
        };

        Some(Self {
            owner,
            ordinal: ordinal_within_kind(erased, source),
            position: source.position(erased),
            allows_mutation: source.allows_mutation(erased),
            default_presence: source.runtime_default(erased),
            default_provider: match source.default_provider(erased) {
                Some(AnySymbolId::UnionPayloadDefaultProvider(provider)) => Some(provider),
                _ => None,
            },
        })
    }
}

fn ordinal_within_kind(child: AnySymbolId, source: &impl RelationshipSource) -> u32 {
    ordinal_among(child, source, |candidate| candidate.kind() == child.kind())
}

fn ordinal_within_generic_parameters(child: AnySymbolId, source: &impl RelationshipSource) -> u32 {
    ordinal_among(child, source, |candidate| {
        matches!(
            candidate,
            AnySymbolId::GenericTypeParameter(_) | AnySymbolId::GenericConstParameter(_)
        )
    })
}

fn ordinal_among(
    child: AnySymbolId,
    source: &impl RelationshipSource,
    mut belongs_to_group: impl FnMut(AnySymbolId) -> bool,
) -> u32 {
    let Some(owner) = source.owner(child) else {
        return 0;
    };

    source
        .members(owner)
        .filter(|candidate| belongs_to_group(*candidate))
        .position(|candidate| candidate == child)
        .and_then(|ordinal| u32::try_from(ordinal).ok())
        .unwrap_or(0)
}

pub(crate) fn callable_owner(owner: AnySymbolId) -> Option<CallableSymbolId> {
    match owner {
        AnySymbolId::Function(id) => Some(id.into()),
        AnySymbolId::TypeCallableMember(id) => Some(id.into()),
        AnySymbolId::TraitCallableMember(id) => Some(id.into()),
        AnySymbolId::TraitCallableFulfillment(id) => Some(id.into()),
        AnySymbolId::Constructor(id) => Some(id.into()),
        AnySymbolId::Finalizer(id) => Some(id.into()),
        AnySymbolId::Destructor(id) => Some(id.into()),
        AnySymbolId::ScopeEnter(id) => Some(id.into()),
        AnySymbolId::ScopeExit(id) => Some(id.into()),
        AnySymbolId::TraitFinalizerRequirement(id) => Some(id.into()),
        AnySymbolId::TraitDestructorRequirement(id) => Some(id.into()),
        AnySymbolId::TraitScopeEnterRequirement(id) => Some(id.into()),
        AnySymbolId::TraitScopeExitRequirement(id) => Some(id.into()),
        AnySymbolId::TraitScopeEnterFulfillment(id) => Some(id.into()),
        AnySymbolId::TraitScopeExitFulfillment(id) => Some(id.into()),
        _ => None,
    }
}

pub(crate) fn predicate_owner(owner: AnySymbolId) -> Option<PredicateDefinitionSymbolId> {
    match owner {
        AnySymbolId::Predicate(id) => Some(id.into()),
        AnySymbolId::TraitPredicateMember(id) => Some(id.into()),
        AnySymbolId::TraitPredicateFulfillment(id) => Some(id.into()),
        _ => None,
    }
}

#[derive(Clone, Debug, Default, Eq, Hash, PartialEq)]
pub(crate) struct ModuleRelationships {
    pub(crate) trusted_capabilities: Box<[TrustedCapabilitySymbolId]>,
    pub(crate) constants: Box<[ConstantSymbolId]>,
    pub(crate) statics: Box<[StaticSymbolId]>,
    pub(crate) functions: Box<[FunctionSymbolId]>,
    pub(crate) predicates: Box<[PredicateSymbolId]>,
    pub(crate) callable_contracts: Box<[CallableContractSymbolId]>,
    pub(crate) callable_overloads: Box<[CallableOverloadSymbolId]>,
    pub(crate) implementation_overloads: Box<[ImplementationOverloadSymbolId]>,
    pub(crate) structures: Box<[StructSymbolId]>,
    pub(crate) unions: Box<[UnionSymbolId]>,
    pub(crate) traits: Box<[TraitSymbolId]>,
    pub(crate) inherent_implementations: Box<[InherentImplementationSymbolId]>,
    pub(crate) unnamed_trait_implementations: Box<[UnnamedTraitImplementationSymbolId]>,
    pub(crate) named_trait_implementations: Box<[NamedTraitImplementationSymbolId]>,
}

impl ModuleRelationships {
    pub(crate) fn new(owner: AnySymbolId, source: &impl RelationshipSource) -> Self {
        Self {
            trusted_capabilities: collect_children!(source, owner, TrustedCapability),
            constants: collect_children!(source, owner, Constant),
            statics: collect_children!(source, owner, Static),
            functions: collect_children!(source, owner, Function),
            predicates: collect_children!(source, owner, Predicate),
            callable_contracts: collect_children!(source, owner, CallableContract),
            callable_overloads: collect_children!(source, owner, CallableOverload),
            implementation_overloads: collect_children!(source, owner, ImplementationOverload),
            structures: collect_children!(source, owner, Struct),
            unions: collect_children!(source, owner, Union),
            traits: collect_children!(source, owner, Trait),
            inherent_implementations: collect_children!(source, owner, InherentImplementation),
            unnamed_trait_implementations: collect_children!(source, owner, UnnamedTraitImplementation),
            named_trait_implementations: collect_children!(source, owner, NamedTraitImplementation),
        }
    }
}

macro_rules! build_from_erased {
    ($relationships:ty: $($id:ty),+ $(,)?) => {
        $(
            impl BuildRelationships<$id> for $relationships {
                fn build(id: $id, source: &impl RelationshipSource) -> Option<Self> {
                    Some(Self::new(id.into(), source))
                }
            }
        )+
    };
}

macro_rules! build_leaf {
    ($($id:ty),+ $(,)?) => {
        $(
            impl BuildRelationships<$id> for LeafRelationships {
                fn build(_id: $id, _source: &impl RelationshipSource) -> Option<Self> {
                    Some(Self)
                }
            }
        )+
    };
}

build_from_erased!(CallableRelationships:
    FunctionSymbolId,
    TypeCallableMemberSymbolId,
    TraitCallableMemberSymbolId,
    TraitCallableFulfillmentSymbolId,
    ConstructorSymbolId,
    FinalizerSymbolId,
    DestructorSymbolId,
    ScopeEnterSymbolId,
    ScopeExitSymbolId,
    TraitFinalizerRequirementSymbolId,
    TraitDestructorRequirementSymbolId,
    TraitScopeEnterRequirementSymbolId,
    TraitScopeExitRequirementSymbolId,
    TraitScopeEnterFulfillmentSymbolId,
    TraitScopeExitFulfillmentSymbolId,
);
build_from_erased!(PredicateRelationships:
    PredicateSymbolId,
    TraitPredicateMemberSymbolId,
    TraitPredicateFulfillmentSymbolId,
);
build_from_erased!(GenericRelationships: CallableContractSymbolId, StaticSymbolId);
build_from_erased!(StructRelationships: StructSymbolId);
build_from_erased!(UnionRelationships: UnionSymbolId);
build_from_erased!(TraitRelationships: TraitSymbolId);
build_from_erased!(ImplementationRelationships:
    InherentImplementationSymbolId,
    UnnamedTraitImplementationSymbolId,
    NamedTraitImplementationSymbolId,
);

build_leaf!(
    TrustedCapabilitySymbolId,
    ConstantSymbolId,
    InherentTypeMemberSymbolId,
    TraitConstantMemberSymbolId,
    TraitTypeMemberSymbolId,
    TraitConstantFulfillmentSymbolId,
    TraitTypeFulfillmentSymbolId,
);

impl BuildRelationships<CallableOverloadSymbolId> for OverloadRelationships {
    fn build(id: CallableOverloadSymbolId, source: &impl RelationshipSource) -> Option<Self> {
        Some(source.overload_arms(id.into()))
    }
}

impl BuildRelationships<ImplementationOverloadSymbolId> for OverloadRelationships {
    fn build(id: ImplementationOverloadSymbolId, source: &impl RelationshipSource) -> Option<Self> {
        Some(source.overload_arms(id.into()))
    }
}

impl BuildRelationships<GenericTypeParameterSymbolId> for GenericParameterRelationships {
    fn build(id: GenericTypeParameterSymbolId, source: &impl RelationshipSource) -> Option<Self> {
        Self::new(id.into(), source)
    }
}

impl BuildRelationships<GenericConstParameterSymbolId> for GenericParameterRelationships {
    fn build(id: GenericConstParameterSymbolId, source: &impl RelationshipSource) -> Option<Self> {
        Self::new(id.into(), source)
    }
}

impl BuildRelationships<CallableParameterSymbolId> for CallableParameterRelationships {
    fn build(id: CallableParameterSymbolId, source: &impl RelationshipSource) -> Option<Self> {
        Self::new(id, source)
    }
}

impl BuildRelationships<PredicateParameterSymbolId> for PredicateParameterRelationships {
    fn build(id: PredicateParameterSymbolId, source: &impl RelationshipSource) -> Option<Self> {
        Self::new(id, source)
    }
}

impl BuildRelationships<UnionVariantSymbolId> for VariantRelationships {
    fn build(id: UnionVariantSymbolId, source: &impl RelationshipSource) -> Option<Self> {
        Self::new(id.into(), source)
    }
}

impl BuildRelationships<StructFieldSymbolId> for StructFieldRelationships {
    fn build(id: StructFieldSymbolId, source: &impl RelationshipSource) -> Option<Self> {
        Self::new(id, source)
    }
}

impl BuildRelationships<UnionPayloadFieldSymbolId> for UnionPayloadFieldRelationships {
    fn build(id: UnionPayloadFieldSymbolId, source: &impl RelationshipSource) -> Option<Self> {
        Self::new(id, source)
    }
}

#[cfg(test)]
mod tests {
    use super::{
        CallableParameterRelationships, GenericParameterRelationships, RelationshipIndex, RelationshipSource,
        ordinal_within_generic_parameters, ordinal_within_kind,
    };
    use crate::collection::SymbolPositions;
    use crate::{
        AnySymbolId, CallableParameterSymbolId, FunctionSymbolId, GenericConstParameterSymbolId,
        GenericTypeParameterSymbolId, SymbolId,
    };

    #[test]
    fn a_symbol_belongs_to_its_first_owner_at_its_first_place() {
        let earlier = FunctionSymbolId::from_symbol_id(SymbolId::new(1));
        let later = FunctionSymbolId::from_symbol_id(SymbolId::new(9));
        let first = CallableParameterSymbolId::from_symbol_id(SymbolId::new(10));
        let second = CallableParameterSymbolId::from_symbol_id(SymbolId::new(11));
        let missing = CallableParameterSymbolId::from_symbol_id(SymbolId::new(12));
        let ty = GenericTypeParameterSymbolId::from_symbol_id(SymbolId::new(13));
        let constant = GenericConstParameterSymbolId::from_symbol_id(SymbolId::new(14));
        let mut index = RelationshipIndex::new(SymbolPositions::Following(SymbolId::new(1)));

        for (child, owner) in [
            (AnySymbolId::from(first), AnySymbolId::from(later)),
            (ty.into(), earlier.into()),
            (constant.into(), earlier.into()),
            (second.into(), earlier.into()),
            (first.into(), later.into()),
            (first.into(), earlier.into()),
            (first.into(), earlier.into()),
        ] {
            index.add_symbol(child, owner);

            for candidate in [
                first.into(),
                second.into(),
                missing.into(),
                ty.into(),
                constant.into(),
            ] {
                let expected = [earlier, later]
                    .map(AnySymbolId::from)
                    .into_iter()
                    .find(|owner| index.children(*owner).contains(&candidate));

                assert_eq!(index.owner(candidate), expected);
            }
        }

        assert_eq!(ordinal_within_kind(second.into(), &index), 0);
        assert_eq!(ordinal_within_kind(first.into(), &index), 1);
        assert_eq!(ordinal_within_generic_parameters(ty.into(), &index), 0);

        assert_eq!(ordinal_within_generic_parameters(constant.into(), &index), 1);

        assert_eq!(index.owner(missing.into()), None);

        let parameter = CallableParameterRelationships::new(first, &index)
            .unwrap_or_else(|| panic!("parameter must retain its callable owner"));

        let generic = GenericParameterRelationships::new(constant.into(), &index)
            .unwrap_or_else(|| panic!("constant must retain its generic owner"));

        assert_eq!(parameter.owner, earlier.into());
        assert_eq!(parameter.ordinal, 1);
        assert_eq!(generic.ordinal, 1);
    }
}
