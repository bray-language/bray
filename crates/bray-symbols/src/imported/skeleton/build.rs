use std::collections::{BTreeMap, BTreeSet};

use crate::collection::SymbolTable;
use crate::relationship::RelationshipIndex;
use crate::{
    AnySymbolId, ExternalDeclarationIdentity, ExternalSymbolKeyData, ImportedSemanticAddress, ImportedSymbolIdentity,
    ImportedSymbolSkeleton, ImportedSymbolSkeletonBuildError, ImportedSymbolSkeletonInput, MemberEntry,
    MemberLookupIndex, MemberLookupResult, MemberValidity, SymbolId, SymbolRelationshipKind,
};

use super::snapshot::LocalSymbolIndex;

#[derive(Clone)]
pub(super) struct AssignedIdentity {
    pub(super) interface: crate::ImportedInterfaceId,
    pub(super) identity: ImportedSymbolIdentity,
    pub(super) id: AnySymbolId,
}

struct AssignedSymbols {
    identities: Vec<AssignedIdentity>,
    local_index: LocalSymbolIndex,
    external_index: Vec<(crate::ExternalSymbolKey, AnySymbolId)>,
}

pub(super) fn build_imported_symbol_skeleton(
    inputs: impl IntoIterator<Item = ImportedSymbolSkeletonInput>,
) -> Result<ImportedSymbolSkeleton, ImportedSymbolSkeletonBuildError> {
    let mut inputs: Vec<_> = inputs.into_iter().collect();

    validate_and_sort_inputs(&mut inputs)?;

    let assigned = assign_symbol_ids(&inputs)?;
    let containers = remap_containers(&assigned.identities, &assigned.local_index)?;

    let (relationship_index, provider_subjects) = build_relationships(&inputs, &assigned, &containers)?;

    let member_indexes = build_member_indexes(&assigned.identities, &relationship_index);
    let re_exports = build_re_exports(&inputs, &assigned.local_index, &member_indexes)?;

    let records =
        super::records::build_records(assigned.identities, &containers, &provider_subjects, &relationship_index)?;

    Ok(records.finish(
        assigned.external_index,
        assigned.local_index,
        re_exports,
        member_indexes,
        &relationship_index,
    ))
}

fn validate_and_sort_inputs(
    inputs: &mut [ImportedSymbolSkeletonInput],
) -> Result<(), ImportedSymbolSkeletonBuildError> {
    inputs.sort_by(|left, right| left.symbols().package().cmp(right.symbols().package()));

    let mut interfaces = BTreeSet::new();
    let mut packages = BTreeSet::new();

    for input in inputs {
        if !interfaces.insert(input.interface()) {
            return Err(ImportedSymbolSkeletonBuildError::DuplicateInterface(input.interface()));
        }

        if !packages.insert(input.symbols().package()) {
            return Err(ImportedSymbolSkeletonBuildError::DuplicatePackage(
                input.symbols().package().clone(),
            ));
        }
    }

    Ok(())
}

/// The symbol that contains each imported symbol.
pub(super) type SymbolContainers = SymbolTable<Option<AnySymbolId>>;

fn assign_symbol_ids(
    inputs: &[ImportedSymbolSkeletonInput],
) -> Result<AssignedSymbols, ImportedSymbolSkeletonBuildError> {
    let mut identities = inputs
        .iter()
        .flat_map(|input| {
            input
                .symbols()
                .symbols()
                .iter()
                .cloned()
                .map(move |identity| (input.interface(), identity))
        })
        .collect::<Vec<_>>();

    let actual = u64::try_from(identities.len()).unwrap_or(u64::MAX);

    if actual > SymbolId::IMPORTED_CAPACITY {
        return Err(ImportedSymbolSkeletonBuildError::SymbolCapacityExceeded {
            actual,
            maximum: SymbolId::IMPORTED_CAPACITY,
        });
    }

    // Every surface is already in key order, so this merges the surfaces. Their packages differ, so all keys do too.
    identities.sort_by(|left, right| left.1.key().cmp(right.1.key()));

    let mut assigned = Vec::with_capacity(identities.len());

    let mut local_index = LocalSymbolIndex::default();
    let mut external_index = Vec::with_capacity(identities.len());

    for (raw, (interface, identity)) in (SymbolId::FIRST_IMPORTED.raw()..=u32::MAX).zip(identities) {
        let symbol_id = SymbolId::new(raw);

        let id = AnySymbolId::from_kind(identity.kind(), symbol_id)
            .ok_or(ImportedSymbolSkeletonBuildError::UnsupportedSymbolKind(identity.kind()))?;

        // The index shares the Arc-backed key with the identity.
        external_index.push((identity.key().clone(), id));

        // Interface-local IDs follow the key order, so each symbol lands at the position of its ID.
        local_index.push(interface, id);

        assigned.push(AssignedIdentity { interface, identity, id });
    }

    Ok(AssignedSymbols { identities: assigned, local_index, external_index })
}

fn remap_containers(
    assigned: &[AssignedIdentity],
    local_index: &LocalSymbolIndex,
) -> Result<SymbolContainers, ImportedSymbolSkeletonBuildError> {
    let mut containers = SymbolContainers::new(SymbolId::FIRST_IMPORTED);

    for assigned in assigned {
        *containers.entry(assigned.id.symbol_id()) = assigned
            .identity
            .container()
            .map(|container| relationship_symbol(local_index, assigned.interface, container))
            .transpose()?;
    }

    Ok(containers)
}

fn build_relationships(
    inputs: &[ImportedSymbolSkeletonInput],
    assigned: &AssignedSymbols,
    containers: &SymbolContainers,
) -> Result<(RelationshipIndex, BTreeMap<AnySymbolId, AnySymbolId>), ImportedSymbolSkeletonBuildError> {
    let mut relationships = inputs
        .iter()
        .flat_map(|input| {
            input
                .relationships()
                .iter()
                .copied()
                .map(move |relationship| (input.interface(), relationship))
        })
        .map(|(interface, relationship)| {
            let owner = relationship_symbol(&assigned.local_index, interface, relationship.owner())?;
            let member = relationship_symbol(&assigned.local_index, interface, relationship.member())?;

            Ok((relationship, owner, member))
        })
        .collect::<Result<Vec<_>, ImportedSymbolSkeletonBuildError>>()?;

    relationships
        .sort_by_key(|(relationship, owner, member)| (relationship.kind(), *owner, relationship.ordinal(), *member));

    let mut index = RelationshipIndex::new(SymbolId::FIRST_IMPORTED);
    let mut provider_subjects = BTreeMap::new();
    let mut contained = SymbolTable::<bool>::new(SymbolId::FIRST_IMPORTED);
    let mut previous = None;
    let mut expected = 0_u64;

    for (relationship, owner, member) in relationships {
        if !relationship.kind().supports(owner.kind(), member.kind()) {
            return Err(ImportedSymbolSkeletonBuildError::InvalidRelationshipKinds {
                relationship: relationship.kind(),
                owner: owner.kind(),
                member: member.kind(),
            });
        }

        let group = (relationship.kind(), owner);

        // The relationships of one kind and owner follow each other.
        if previous != Some(group) {
            previous = Some(group);
            expected = 0;
        }

        if u64::from(relationship.ordinal()) != expected {
            return Err(ImportedSymbolSkeletonBuildError::NonCanonicalRelationshipOrdinal {
                relationship: relationship.kind(),
                owner,
                expected,
                actual: relationship.ordinal(),
            });
        }

        expected += 1;

        if relationship.allows_mutation() {
            if !matches!(member, AnySymbolId::StructField(_) | AnySymbolId::UnionPayloadField(_)) {
                return Err(ImportedSymbolSkeletonBuildError::InvalidRelationshipKinds {
                    relationship: relationship.kind(),
                    owner: owner.kind(),
                    member: member.kind(),
                });
            }

            index.allow_mutation(member);
        }

        if relationship.position() == crate::CallablePosition::PositionalOrNamed {
            if !matches!(member, AnySymbolId::UnionPayloadField(_)) {
                return Err(ImportedSymbolSkeletonBuildError::InvalidRelationshipKinds {
                    relationship: relationship.kind(),
                    owner: owner.kind(),
                    member: member.kind(),
                });
            }

            index.allow_positional(member);
        }

        if relationship.kind() != SymbolRelationshipKind::OverloadArm {
            if containers.get(member.symbol_id()).copied().flatten() != Some(owner) {
                return Err(ImportedSymbolSkeletonBuildError::RelationshipContainmentMismatch { owner, member });
            }

            if std::mem::replace(contained.entry(member.symbol_id()), true) {
                return Err(ImportedSymbolSkeletonBuildError::DuplicateContainment(member));
            }
        }

        match relationship.kind() {
            SymbolRelationshipKind::OverloadArm => {
                index.add_imported_overload_arm(owner, member);
            }
            SymbolRelationshipKind::DefaultProvider => {
                index.add_provider(owner, member);
                provider_subjects.insert(member, owner);
            }
            _ => index.add_symbol(member, owner),
        }
    }

    for assigned in &assigned.identities {
        let symbol = assigned.id.symbol_id();

        if assigned.identity.container().is_some() && !contained.get(symbol).is_some_and(|contained| *contained) {
            return Err(ImportedSymbolSkeletonBuildError::MissingContainment(assigned.id));
        }
    }

    Ok((index, provider_subjects))
}

fn build_re_exports(
    inputs: &[ImportedSymbolSkeletonInput],
    local_index: &LocalSymbolIndex,
    member_indexes: &BTreeMap<AnySymbolId, MemberLookupIndex<AnySymbolId>>,
) -> Result<super::snapshot::ImportedReExports, ImportedSymbolSkeletonBuildError> {
    let mut re_exports = BTreeMap::<_, BTreeMap<_, _>>::new();

    for input in inputs {
        for edge in input.re_exports() {
            let owner = lookup_symbol(local_index, ImportedSemanticAddress::new(input.interface(), edge.owner()))?;
            let target = lookup_symbol(local_index, edge.target())?;

            if !matches!(owner, AnySymbolId::Module(_)) {
                return Err(ImportedSymbolSkeletonBuildError::InvalidLookupOwner(owner));
            }

            let is_declared = member_indexes
                .get(&owner)
                .is_some_and(|members| members.lookup(edge.name().as_str()) != MemberLookupResult::NotFound);

            // The names are Arc-backed.
            let name = edge.name().clone();
            let entry = (target, edge.visibility());

            if is_declared || re_exports.entry(owner).or_default().insert(name, entry).is_some() {
                return Err(ImportedSymbolSkeletonBuildError::DuplicateLookupName { owner, name: edge.name().clone() });
            }
        }
    }

    Ok(re_exports)
}

fn build_member_indexes(
    identities: &[AssignedIdentity],
    relationship_index: &RelationshipIndex,
) -> BTreeMap<AnySymbolId, MemberLookupIndex<AnySymbolId>> {
    let member_entry = |member: AnySymbolId| {
        // The symbol IDs count the identities.
        let position = member.symbol_id().raw() - SymbolId::FIRST_IMPORTED.raw();
        let identity = &identities[position as usize].identity;

        let ExternalSymbolKeyData::Declaration {
            identity: ExternalDeclarationIdentity::Name(name), ..
        } = identity.key().data()
        else {
            return None;
        };

        Some(MemberEntry::new(
            member,
            name.clone(),
            identity.visibility(),
            MemberValidity::Valid,
        ))
    };

    identities
        .iter()
        .filter_map(|assigned| {
            let entries = relationship_index
                .children(assigned.id)
                .iter()
                .copied()
                .filter_map(member_entry)
                .collect::<Vec<_>>();

            if entries.is_empty() {
                return None;
            }

            let index = MemberLookupIndex::new(entries)
                .expect("validated imported relationships must contain distinct members");

            Some((assigned.id, index))
        })
        .collect()
}

fn relationship_symbol(
    local_index: &LocalSymbolIndex,
    interface: crate::ImportedInterfaceId,
    symbol: crate::InterfaceSymbolId,
) -> Result<AnySymbolId, ImportedSymbolSkeletonBuildError> {
    local_index
        .symbol(ImportedSemanticAddress::new(interface, symbol))
        .ok_or(ImportedSymbolSkeletonBuildError::RelationshipSymbolOutOfBounds { interface, symbol })
}

fn lookup_symbol(
    local_index: &LocalSymbolIndex,
    address: ImportedSemanticAddress,
) -> Result<AnySymbolId, ImportedSymbolSkeletonBuildError> {
    local_index
        .symbol(address)
        .ok_or(ImportedSymbolSkeletonBuildError::LookupSymbolOutOfBounds {
            interface: address.interface(),
            symbol: address.symbol(),
        })
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use crate::{
        ImportedInterfaceId, ImportedReExport, ImportedSemanticAddress, ImportedSymbolSkeleton,
        ImportedSymbolSkeletonBuildError, ImportedSymbolSkeletonInput, InterfaceSymbolId, SymbolRelationship,
        SymbolRelationshipKind,
    };

    use super::super::test_support::{build_skeleton, interface_fixture, symbol_name};

    #[test]
    fn external_key_assignment_is_deterministic_under_interface_permutations() {
        let first = interface_fixture(7, "z.package", "zeta");
        let second = interface_fixture(4, "a.package", "alpha");

        let forward = build_skeleton([first.input.clone(), second.input.clone()]);
        let reverse = build_skeleton([second.input, first.input]);

        assert_eq!(forward, reverse);

        assert_eq!(
            forward.symbol_by_external_key(&first.package_key),
            reverse.symbol_by_external_key(&first.package_key)
        );

        assert_eq!(
            forward.symbol_by_external_key(&second.function_key),
            reverse.symbol_by_external_key(&second.function_key)
        );

        let function = forward
            .symbol_by_external_key(&first.function_key)
            .unwrap_or_else(|| panic!("fixture function must receive an imported identity"));

        let module = forward
            .symbol_by_external_key(&first.module_key)
            .unwrap_or_else(|| panic!("fixture module must receive an imported identity"));

        assert_eq!(forward.member_name(function).map(|name| name.as_str()), Some("zeta"));

        assert_eq!(
            forward.lookup_member(module, "zeta"),
            crate::MemberLookupResult::Found(function)
        );
    }

    #[test]
    fn out_of_bounds_relationship_symbols_are_rejected() {
        let fixture = interface_fixture(2, "example.package", "run");

        let malformed = ImportedSymbolSkeletonInput::new(
            ImportedInterfaceId::new(2),
            fixture.input.symbols().clone(),
            Arc::new([SymbolRelationship::new(
                SymbolRelationshipKind::ModuleMember,
                InterfaceSymbolId::new(1),
                InterfaceSymbolId::new(99),
                0,
            )]),
            [],
        );

        assert_eq!(
            ImportedSymbolSkeleton::try_new([malformed]),
            Err(ImportedSymbolSkeletonBuildError::RelationshipSymbolOutOfBounds {
                interface: ImportedInterfaceId::new(2),
                symbol: InterfaceSymbolId::new(99),
            })
        );
    }

    #[test]
    fn incompatible_relationship_kinds_are_rejected() {
        let fixture = interface_fixture(2, "example.package", "run");

        let malformed = ImportedSymbolSkeletonInput::new(
            ImportedInterfaceId::new(2),
            fixture.input.symbols().clone(),
            Arc::new([SymbolRelationship::new(
                SymbolRelationshipKind::PackageModule,
                InterfaceSymbolId::new(0),
                InterfaceSymbolId::new(2),
                0,
            )]),
            [],
        );

        let error = ImportedSymbolSkeleton::try_new([malformed]);

        assert!(matches!(
            error,
            Err(ImportedSymbolSkeletonBuildError::InvalidRelationshipKinds {
                relationship: SymbolRelationshipKind::PackageModule,
                ..
            })
        ));
    }

    #[test]
    fn a_re_export_cannot_take_the_name_of_a_declaration_of_its_module() {
        let fixture = interface_fixture(2, "example.package", "run");
        let interface = fixture.input.interface();
        let module = InterfaceSymbolId::new(1);

        let input = ImportedSymbolSkeletonInput::new(
            interface,
            fixture.input.symbols().clone(),
            fixture.input.relationships().into(),
            [ImportedReExport::new(
                module,
                symbol_name("run"),
                ImportedSemanticAddress::new(interface, module),
                crate::MemberVisibility::Public,
            )],
        );

        assert!(matches!(
            super::build_imported_symbol_skeleton([input]),
            Err(ImportedSymbolSkeletonBuildError::DuplicateLookupName { name, .. }) if name.as_str() == "run"
        ));
    }
}
