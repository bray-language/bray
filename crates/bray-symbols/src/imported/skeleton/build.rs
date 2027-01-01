use std::collections::{BTreeMap, BTreeSet};

use crate::collection::SymbolPositions;
use crate::relationship::RelationshipIndex;
use crate::{
    AnySymbolId, CallablePosition, ExternalDeclarationIdentity, ExternalSymbolKeyData, ImportedSemanticAddress,
    ImportedSymbolSkeleton, ImportedSymbolSkeletonBuildError, ImportedSymbolSkeletonInput, MemberEntry,
    MemberLookupIndex, MemberLookupResult, MemberValidity, SymbolId, SymbolRelationshipKind,
};

use super::surfaces::{ImportedSurface, ImportedSurfaces};

pub(super) fn build_imported_symbol_skeleton(
    inputs: impl IntoIterator<Item = ImportedSymbolSkeletonInput>,
) -> Result<ImportedSymbolSkeleton, ImportedSymbolSkeletonBuildError> {
    let mut inputs: Vec<_> = inputs.into_iter().collect();

    validate_and_sort_inputs(&mut inputs)?;

    let surfaces = ImportedSurfaces::new(&inputs)?;
    let relationship_index = build_relationships(&inputs, &surfaces);

    let member_indexes = build_member_indexes(&surfaces, &relationship_index);
    let re_exports = build_re_exports(&inputs, &surfaces, &member_indexes)?;

    let records = super::records::build_records(&surfaces, &relationship_index)?;

    Ok(records.finish(surfaces, re_exports, member_indexes, &relationship_index))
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

/// Indexes the relationships of all interfaces, which each surface has already validated and ordered.
fn build_relationships(inputs: &[ImportedSymbolSkeletonInput], surfaces: &ImportedSurfaces) -> RelationshipIndex {
    let mut index = RelationshipIndex::new(SymbolPositions::Following(SymbolId::FIRST_IMPORTED));

    for (input, surface) in inputs.iter().zip(surfaces.iter()) {
        for relationship in input.relationships() {
            let owner = surface.contained(relationship.owner());
            let member = surface.contained(relationship.member());

            if relationship.allows_mutation() {
                index.allow_mutation(member);
            }

            if relationship.position() == CallablePosition::PositionalOrNamed {
                index.allow_positional(member);
            }

            match relationship.kind() {
                SymbolRelationshipKind::OverloadArm => index.add_imported_overload_arm(owner, member),
                SymbolRelationshipKind::DefaultProvider => index.add_provider(owner, member),
                _ => index.add_symbol(member, owner),
            }
        }
    }

    index
}

fn build_re_exports(
    inputs: &[ImportedSymbolSkeletonInput],
    surfaces: &ImportedSurfaces,
    member_indexes: &BTreeMap<AnySymbolId, MemberLookupIndex<AnySymbolId>>,
) -> Result<super::snapshot::ImportedReExports, ImportedSymbolSkeletonBuildError> {
    let mut re_exports = BTreeMap::<_, BTreeMap<_, _>>::new();

    for input in inputs {
        for edge in input.re_exports() {
            let owner = lookup_symbol(surfaces, ImportedSemanticAddress::new(input.interface(), edge.owner()))?;
            let target = lookup_symbol(surfaces, edge.target())?;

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
    surfaces: &ImportedSurfaces,
    relationship_index: &RelationshipIndex,
) -> BTreeMap<AnySymbolId, MemberLookupIndex<AnySymbolId>> {
    surfaces
        .iter()
        .flat_map(|surface| surface.symbols().map(move |(owner, _)| (surface, owner)))
        .filter_map(|(surface, owner)| {
            let entries = relationship_index
                .children(owner)
                .iter()
                .filter_map(|member| member_entry(surface, *member))
                .collect::<Vec<_>>();

            if entries.is_empty() {
                return None;
            }

            let index = MemberLookupIndex::new(entries)
                .expect("validated imported relationships must contain distinct members");

            Some((owner, index))
        })
        .collect()
}

fn member_entry(surface: &ImportedSurface, member: AnySymbolId) -> Option<MemberEntry<AnySymbolId>> {
    let identity = surface.identity(member);

    let ExternalSymbolKeyData::Declaration {
        identity: ExternalDeclarationIdentity::Name(name), ..
    } = identity.key().data()
    else {
        return None;
    };

    // The name is Arc-backed.
    Some(MemberEntry::new(
        member,
        name.clone(),
        identity.visibility(),
        MemberValidity::Valid,
    ))
}

fn lookup_symbol(
    surfaces: &ImportedSurfaces,
    address: ImportedSemanticAddress,
) -> Result<AnySymbolId, ImportedSymbolSkeletonBuildError> {
    surfaces
        .symbol(address)
        .ok_or(ImportedSymbolSkeletonBuildError::LookupSymbolOutOfBounds {
            interface: address.interface(),
            symbol: address.symbol(),
        })
}

#[cfg(test)]
mod tests {
    use crate::{
        ImportedReExport, ImportedSemanticAddress, ImportedSymbolSkeletonBuildError, ImportedSymbolSkeletonInput,
        InterfaceSymbolId,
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
