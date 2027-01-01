mod choice;
mod coherence;
mod conformance;
mod coverage;
mod dispatch;
mod family;
mod fulfillment;
mod imported;
mod index;
mod instance;
mod iterable;
mod matching;
mod member_use;
mod optionality;
mod participation;
mod parts;
mod query;
mod requirements;
mod selection;
mod stated;
mod trait_self;
mod traits;
mod type_form;

pub(super) use choice::ConstrainingScope;
pub(in crate::compilation) use coherence::has_overlap;
pub(in crate::compilation) use conformance::{FulfilledMember, entry_checked_requirements, inherited_contract_clauses};
pub(in crate::compilation) use dispatch::witness_callable;
pub(super) use fulfillment::{
    TypeValuedMemberResolution, callable_instance, fulfilled_callable, fulfilled_member_type, fulfilled_type,
    has_default, implementation_callable_instance, implementation_constant_instance, implementation_fulfillments,
    implementation_instance_requirement, implementation_requirement, instantiate_fulfillment,
    instantiate_implementation_member, matching_implementation_witness, own_implementation_instance, selected_callable,
    selected_predicate, selected_type_fulfillment, selected_type_valued_member,
};
pub(super) use imported::{NeededTrait, UnimportedImplementation};
pub(super) use index::ImplementationHeader;
pub(in crate::compilation) use index::ImplementationHeaderIndex;
pub(in crate::compilation) use optionality::presents_optional_trait_result;
pub(in crate::compilation) use parts::PartCopy;
pub(in crate::compilation) use parts::PartTraits;
pub(super) use requirements::ConstraintRequirement;
pub(in crate::compilation) use stated::StatingMap;
pub(in crate::compilation) use trait_self::contextual_owner;
pub(in crate::compilation) use traits::ImplementedTraits;
