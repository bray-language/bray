use bray_symbols::{CallablePosition, ImportedPackageIdentitySurface, ImportedSymbolIdentityInput, SymbolKind};

use super::{
    DependencyInterfaceId, InterfaceDependency, InterfaceProductKind, InterfaceReExport, InterfaceSymbolReference,
    PackageInterfaceIdentity, PackageInterfaceSurface, PackageInterfaceSurfaceBuildError, SymbolRelationship,
    SymbolRelationshipKind,
};

impl PackageInterfaceSurface {
    /// Validates and canonicalizes all eagerly loaded identity-surface records.
    pub fn try_new(
        identity: PackageInterfaceIdentity,
        dependencies: impl IntoIterator<Item = InterfaceDependency>,
        symbols: impl IntoIterator<Item = ImportedSymbolIdentityInput>,
        relationships: impl IntoIterator<Item = SymbolRelationship>,
        re_exports: impl IntoIterator<Item = InterfaceReExport>,
    ) -> Result<Self, PackageInterfaceSurfaceBuildError> {
        if identity.kind() != InterfaceProductKind::Library {
            return Err(PackageInterfaceSurfaceBuildError::NonLibraryProduct);
        }

        let (dependencies, dependency_remap) = canonical_dependencies(dependencies)?;

        // Package identities, external keys, and names are Arc-backed immutable values.
        let symbols = ImportedPackageIdentitySurface::try_new(identity.package().clone(), symbols)
            .map_err(PackageInterfaceSurfaceBuildError::Identity)?;

        let relationships = canonical_relationships(&symbols, relationships)?;

        let re_exports = canonical_re_exports(&symbols, &dependencies, &dependency_remap, re_exports)?;

        Ok(Self {
            identity,
            dependencies: dependencies.into(),
            symbols,
            relationships: relationships.into(),
            re_exports: re_exports.into(),
        })
    }
}

fn canonical_dependencies(
    dependencies: impl IntoIterator<Item = InterfaceDependency>,
) -> Result<(Vec<InterfaceDependency>, Vec<DependencyInterfaceId>), PackageInterfaceSurfaceBuildError> {
    let mut dependencies: Vec<_> = dependencies.into_iter().enumerate().collect();

    if dependencies.len() > u32::MAX as usize {
        return Err(PackageInterfaceSurfaceBuildError::DependencyCountOverflow);
    }

    dependencies.sort_by(|(_, left), (_, right)| left.cmp(right));

    for pair in dependencies.windows(2) {
        if pair[0].1.package() == pair[1].1.package() {
            return Err(PackageInterfaceSurfaceBuildError::DuplicateDependencyPackage(
                pair[1].1.package().clone(),
            ));
        }
    }

    let mut remap = vec![DependencyInterfaceId::new(0); dependencies.len()];

    for (canonical_index, (original_index, _)) in dependencies.iter().enumerate() {
        let Some(canonical) = DependencyInterfaceId::try_from_index(canonical_index) else {
            return Err(PackageInterfaceSurfaceBuildError::DependencyCountOverflow);
        };

        remap[*original_index] = canonical;
    }

    Ok((dependencies.into_iter().map(|(_, dependency)| dependency).collect(), remap))
}

fn canonical_relationships(
    symbols: &ImportedPackageIdentitySurface,
    relationships: impl IntoIterator<Item = SymbolRelationship>,
) -> Result<Vec<SymbolRelationship>, PackageInterfaceSurfaceBuildError> {
    let mut relationships: Vec<_> = relationships.into_iter().collect();

    relationships.sort();

    let mut contained = vec![false; symbols.symbols().len()];
    let mut group = None;
    let mut expected = 0;

    for relationship in &relationships {
        let Some(owner) = symbols.symbol(relationship.owner()) else {
            return Err(PackageInterfaceSurfaceBuildError::RelationshipSymbolOutOfBounds(*relationship));
        };

        let Some(member) = symbols.symbol(relationship.member()) else {
            return Err(PackageInterfaceSurfaceBuildError::RelationshipSymbolOutOfBounds(*relationship));
        };

        if !relationship.kind().supports(owner.kind(), member.kind()) {
            return Err(PackageInterfaceSurfaceBuildError::InvalidRelationship(*relationship));
        }

        if relationship.allows_mutation()
            && !matches!(member.kind(), SymbolKind::StructField | SymbolKind::UnionPayloadField)
        {
            return Err(PackageInterfaceSurfaceBuildError::InvalidRelationship(*relationship));
        }

        if relationship.position() == CallablePosition::PositionalOrNamed
            && member.kind() != SymbolKind::UnionPayloadField
        {
            return Err(PackageInterfaceSurfaceBuildError::InvalidRelationship(*relationship));
        }

        // The relationships of one kind and owner follow each other.
        let current = (relationship.kind(), relationship.owner());

        if group.replace(current) != Some(current) {
            expected = 0;
        }

        if relationship.ordinal() != expected {
            return Err(PackageInterfaceSurfaceBuildError::InvalidRelationshipPosition {
                relationship: *relationship,
                expected,
            });
        }

        expected += 1;

        if relationship.kind() == SymbolRelationshipKind::OverloadArm {
            continue;
        }

        if member.container() != Some(relationship.owner()) {
            return Err(PackageInterfaceSurfaceBuildError::InvalidRelationship(*relationship));
        }

        let position = member.id().to_index().expect("a symbol of the table has an index");

        if std::mem::replace(&mut contained[position], true) {
            return Err(PackageInterfaceSurfaceBuildError::DuplicateContainment(member.id()));
        }
    }

    let missing = symbols
        .symbols()
        .iter()
        .zip(contained)
        .find(|(symbol, contained)| symbol.container().is_some() && !contained);

    if let Some((symbol, _)) = missing {
        return Err(PackageInterfaceSurfaceBuildError::MissingContainment(symbol.id()));
    }

    Ok(relationships)
}

fn canonical_re_exports(
    symbols: &ImportedPackageIdentitySurface,
    dependencies: &[InterfaceDependency],
    dependency_remap: &[DependencyInterfaceId],
    re_exports: impl IntoIterator<Item = InterfaceReExport>,
) -> Result<Vec<InterfaceReExport>, PackageInterfaceSurfaceBuildError> {
    let mut re_exports: Vec<_> = re_exports
        .into_iter()
        .map(|edge| {
            edge.remap_dependency(dependency_remap)
                .map_err(PackageInterfaceSurfaceBuildError::DependencyOutOfBounds)
        })
        .collect::<Result<_, _>>()?;

    re_exports.sort();

    let mut previous = None;

    for edge in &re_exports {
        let Some(owner) = symbols.symbol(edge.owner()) else {
            return Err(PackageInterfaceSurfaceBuildError::ExportOwnerOutOfBounds(edge.owner()));
        };

        if owner.kind() != SymbolKind::Module {
            return Err(PackageInterfaceSurfaceBuildError::InvalidExportOwner(edge.owner()));
        }

        validate_target(symbols, dependencies, edge)?;

        // Re-exports of the same name from one module follow each other.
        let export = (edge.owner(), edge.name());

        if previous.replace(export) == Some(export) {
            return Err(PackageInterfaceSurfaceBuildError::DuplicateExportName {
                owner: edge.owner(),
                name: edge.name().clone(),
            });
        }
    }

    Ok(re_exports)
}

fn validate_target(
    symbols: &ImportedPackageIdentitySurface,
    dependencies: &[InterfaceDependency],
    edge: &InterfaceReExport,
) -> Result<(), PackageInterfaceSurfaceBuildError> {
    match edge.target() {
        InterfaceSymbolReference::Local(target) => {
            if symbols.symbol(*target).is_none() {
                return Err(PackageInterfaceSurfaceBuildError::ExportTargetOutOfBounds(*target));
            }
        }
        InterfaceSymbolReference::Dependency { dependency, key } => {
            let Some(reference) = dependency.to_index().and_then(|index| dependencies.get(index)) else {
                return Err(PackageInterfaceSurfaceBuildError::DependencyOutOfBounds(*dependency));
            };

            if key.package_identity() != reference.package() {
                return Err(PackageInterfaceSurfaceBuildError::DependencyKeyPackageMismatch(*dependency));
            }
        }
        InterfaceSymbolReference::CompilerKnown(_) => {
            return Err(PackageInterfaceSurfaceBuildError::CompilerKnownReExport(edge.owner()));
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use bray_symbols::PackageIdentity;

    use crate::test_support::package_version;
    use crate::{
        InterfaceContentHash, InterfaceDependency, InterfaceProductIdentity, InterfaceProductKind,
        PackageInterfaceIdentity, PackageInterfaceSurface, PackageInterfaceSurfaceBuildError,
    };

    #[test]
    fn only_library_products_can_publish_interfaces() {
        let identity = identity(InterfaceProductKind::Executable);

        assert_eq!(
            PackageInterfaceSurface::try_new(identity, [], [], [], []),
            Err(PackageInterfaceSurfaceBuildError::NonLibraryProduct)
        );
    }

    #[test]
    fn dependency_packages_are_unique_after_canonical_ordering() {
        let dependency = InterfaceDependency::new(
            package("dependency"),
            product("library"),
            InterfaceContentHash::from_bytes([1; 32]),
        );

        assert_eq!(
            PackageInterfaceSurface::try_new(
                identity(InterfaceProductKind::Library),
                [dependency.clone(), dependency],
                [],
                [],
                []
            ),
            Err(PackageInterfaceSurfaceBuildError::DuplicateDependencyPackage(package(
                "dependency"
            )))
        );
    }

    fn identity(kind: InterfaceProductKind) -> PackageInterfaceIdentity {
        match PackageInterfaceIdentity::try_new(package("example"), package_version(), product("main"), kind, "v1") {
            Some(identity) => identity,
            None => panic!("test package-interface identity must be valid"),
        }
    }

    fn package(value: &str) -> PackageIdentity {
        match PackageIdentity::try_new(value) {
            Some(identity) => identity,
            None => panic!("test package identity must be valid"),
        }
    }

    fn product(value: &str) -> InterfaceProductIdentity {
        match InterfaceProductIdentity::try_new(value) {
            Some(identity) => identity,
            None => panic!("test product identity must be valid"),
        }
    }
}
