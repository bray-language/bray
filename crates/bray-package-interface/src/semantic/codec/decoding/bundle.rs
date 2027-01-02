use std::collections::BTreeMap;

use bray_diagnostics::{DiagnosticInterfaceDeclarationRule as Rule, DiagnosticInterfaceSemanticSubject};

use super::directory::{SemanticDirectory, entry_mismatch};
use super::{contract, declaration, surface, template, value};

use crate::semantic::codec::common::{SemanticDecodeContext, broken_declaration_rule};
use crate::semantic::codec::traversal::decode_value;
use crate::{
    ImplementationOutline, InterfaceImplementationRecord, InterfaceSectionTag, InterfaceSemantics,
    InterfaceSymbolReference, InterfaceTraitApplication, InterfaceType, InterfaceValidationError,
    OutlinedImplementation, PackageInterfaceSurface, ValidatedInterfaceSection,
};

pub(crate) const COMPLETE_SEMANTIC_SECTIONS: &[InterfaceSectionTag] = &[
    InterfaceSectionTag::SemanticRecordDirectory,
    InterfaceSectionTag::SemanticTypes,
    InterfaceSectionTag::Constants,
    InterfaceSectionTag::Contracts,
    InterfaceSectionTag::DeclarationTemplates,
    InterfaceSectionTag::Implementations,
    InterfaceSectionTag::TargetDependencies,
    InterfaceSectionTag::DeclarationSemantics,
];

/// Decodes and validates every semantic record section in one package interface.
pub fn decode_semantics(
    sections: &[ValidatedInterfaceSection<'_>],
    surface: &PackageInterfaceSurface,
) -> Result<InterfaceSemantics, InterfaceValidationError> {
    let directory = required_section(sections, InterfaceSectionTag::SemanticRecordDirectory)?;
    let types = required_section(sections, InterfaceSectionTag::SemanticTypes)?;
    let constants = required_section(sections, InterfaceSectionTag::Constants)?;
    let contracts = required_section(sections, InterfaceSectionTag::Contracts)?;
    let declarations = required_section(sections, InterfaceSectionTag::DeclarationSemantics)?;
    let templates = required_section(sections, InterfaceSectionTag::DeclarationTemplates)?;
    let implementations = required_section(sections, InterfaceSectionTag::Implementations)?;
    let targets = required_section(sections, InterfaceSectionTag::TargetDependencies)?;
    let provenance = optional_section(sections, InterfaceSectionTag::SourceProvenance);

    let mut context = SemanticDecodeContext::new();
    let mut semantics = value::decode_types(types, &mut context)?;

    value::decode_constants(constants, &mut context, &mut semantics)?;
    contract::decode_contracts(contracts, &mut context, &mut semantics)?;
    declaration::decode_declarations(declarations, &mut context, &mut semantics)?;
    template::decode_templates(templates, &mut context, &mut semantics)?;
    surface::decode_implementations(implementations, &mut context, &mut semantics)?;
    surface::decode_target_dependencies(targets, &mut context, &mut semantics)?;

    if let Some(provenance) = provenance {
        surface::decode_provenance(provenance, &mut context, &mut semantics)?;
    }

    semantics.validate(surface)?;

    let encoded_directory = SemanticDirectory::read(directory)?.entries(&mut context)?;

    let expected = semantics.semantic_directory();
    let field = crate::InterfaceValidationField::SemanticDirectoryEntry;

    if encoded_directory.len() != expected.len() {
        return Err(crate::semantic::codec::malformed(
            crate::InterfaceMalformedCause::CountMismatch {
                field,
                expected: expected.len() as u64,
                actual: encoded_directory.len() as u64,
            },
        ));
    }

    if let Some((index, (actual, expected))) = encoded_directory
        .iter()
        .zip(expected.iter())
        .enumerate()
        .find(|(_, (actual, expected))| actual != expected)
    {
        return Err(entry_mismatch(index, actual, expected));
    }

    Ok(semantics)
}

/// Decodes the traits of some implementations with the outermost layers of their subjects, and which implementations
/// overlap apart from a constraint.
pub(crate) fn decode_implementation_outline(
    types: ValidatedInterfaceSection<'_>,
    implementations: ValidatedInterfaceSection<'_>,
    owners: &[bray_symbols::InterfaceSymbolId],
) -> Result<ImplementationOutline, InterfaceValidationError> {
    let mut context = SemanticDecodeContext::new();

    let types = value::decode_type_tables(types)?;
    let tables = surface::decode_implementation_tables(implementations)?;

    let records = tables
        .implementations
        .decode_all(&mut context, decode_value::<InterfaceImplementationRecord>)?;

    let records = records
        .iter()
        .map(|record| (&record.implementation, record))
        .collect::<BTreeMap<_, _>>();

    let mut implementations = Vec::with_capacity(owners.len());

    for owner in owners {
        let Some((record, application)) = records
            .get(&InterfaceSymbolReference::Local(*owner))
            .and_then(|record| Some((record, record.trait_application?)))
        else {
            return Err(broken_declaration_rule(
                Rule::DirectoryRecordMissing,
                Some(DiagnosticInterfaceSemanticSubject::Declaration(owner.raw())),
            ));
        };

        let application: InterfaceTraitApplication =
            types.trait_applications.decode(application.raw(), &mut context, decode_value)?;

        let subject: InterfaceType = types.types.decode(record.subject.raw(), &mut context, decode_value)?;

        let borrowed = match &subject {
            InterfaceType::Borrow { target, .. } => {
                Some(types.types.decode(target.raw(), &mut context, decode_value)?)
            }
            _ => None,
        };

        implementations.push(OutlinedImplementation {
            definition: application.definition().clone(),
            subject,
            borrowed,
            constructs_from_parts: record.constructs_from_parts,
        });
    }

    let conditional_overlaps = tables.conditional_overlaps.decode_all(&mut context, decode_value)?;

    Ok(ImplementationOutline { implementations, conditional_overlaps })
}

pub(crate) const fn selected_semantic_sections(
    kind: crate::InterfaceSemanticRecordKind,
) -> &'static [InterfaceSectionTag] {
    const VALUE_SECTIONS: &[InterfaceSectionTag] = &[
        InterfaceSectionTag::SemanticRecordDirectory,
        InterfaceSectionTag::SemanticTypes,
        InterfaceSectionTag::Constants,
        InterfaceSectionTag::Contracts,
    ];

    const DECLARATION_SECTIONS: &[InterfaceSectionTag] = &[
        InterfaceSectionTag::SemanticRecordDirectory,
        InterfaceSectionTag::SemanticTypes,
        InterfaceSectionTag::Constants,
        InterfaceSectionTag::Contracts,
        InterfaceSectionTag::DeclarationSemantics,
    ];

    const IMPLEMENTATION_SECTIONS: &[InterfaceSectionTag] = &[
        InterfaceSectionTag::SemanticRecordDirectory,
        InterfaceSectionTag::SemanticTypes,
        InterfaceSectionTag::Constants,
        InterfaceSectionTag::Contracts,
        InterfaceSectionTag::DeclarationSemantics,
        InterfaceSectionTag::Implementations,
        InterfaceSectionTag::TargetDependencies,
    ];

    const TARGET_SECTIONS: &[InterfaceSectionTag] = &[
        InterfaceSectionTag::SemanticRecordDirectory,
        InterfaceSectionTag::SemanticTypes,
        InterfaceSectionTag::Constants,
        InterfaceSectionTag::Contracts,
        InterfaceSectionTag::TargetDependencies,
    ];

    match kind {
        crate::InterfaceSemanticRecordKind::CallableSignature
        | crate::InterfaceSemanticRecordKind::CallableContracts
        | crate::InterfaceSemanticRecordKind::PredicateDefinition
        | crate::InterfaceSemanticRecordKind::DeclarationTemplate => COMPLETE_SEMANTIC_SECTIONS,
        crate::InterfaceSemanticRecordKind::GenericDeclaration
        | crate::InterfaceSemanticRecordKind::CallableParameterDefault
        | crate::InterfaceSemanticRecordKind::DeclaredType
        | crate::InterfaceSemanticRecordKind::TypeRepresentation => DECLARATION_SECTIONS,
        crate::InterfaceSemanticRecordKind::GenericConstraint
        | crate::InterfaceSemanticRecordKind::CallFacts
        | crate::InterfaceSemanticRecordKind::TypeRequirements
        | crate::InterfaceSemanticRecordKind::TraitRefinement
        | crate::InterfaceSemanticRecordKind::GenericNeeds => VALUE_SECTIONS,
        crate::InterfaceSemanticRecordKind::Implementation => IMPLEMENTATION_SECTIONS,
        crate::InterfaceSemanticRecordKind::TargetProperty
        | crate::InterfaceSemanticRecordKind::Abi
        | crate::InterfaceSemanticRecordKind::Runtime => TARGET_SECTIONS,
    }
}

pub(super) fn required_section<'bytes>(
    sections: &[ValidatedInterfaceSection<'bytes>],
    tag: InterfaceSectionTag,
) -> Result<ValidatedInterfaceSection<'bytes>, InterfaceValidationError> {
    optional_section(sections, tag).ok_or(InterfaceValidationError::Malformed {
        context: crate::InterfaceValidationContext::Section(tag),
        cause: crate::InterfaceMalformedCause::SectionMissing,
    })
}

fn optional_section<'bytes>(
    sections: &[ValidatedInterfaceSection<'bytes>],
    tag: InterfaceSectionTag,
) -> Option<ValidatedInterfaceSection<'bytes>> {
    sections.iter().copied().find(|section| section.tag() == tag)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use bray_bound_tree::CheckedTemplateKind;
    use bray_runtime_interface::{
        ExecutionLaneRequirement, PanicAbiIdentity, ProtectedAsyncFrameId, ProtectedFrameAbiVersions, RuntimeAbiRole,
        RuntimeAbiVersion, RuntimeCapability, RuntimeIdentity, RuntimeRequirements,
    };
    use bray_symbols::{
        AccessClauses, AccessPath, AccessPathBound, AccessPathRoot, AccessPathStep, CallFacts,
        CallableSignatureTemplate, DeclaredStorageShape, DeclaredStructStorageField, DeclaredStructStorageMember,
        InterfaceSymbolId, PredicateDefinitionState, PredicateSignatureTemplate, SymbolKind, SymbolName, SymbolOrdinal,
    };
    use bray_target::TargetIdentity;

    use super::super::test_support::{
        OwnedSection, UNKNOWN_TAG, append_record, owned_section_views, record_directory_entry, record_range,
        record_range_with_local_owner,
    };
    use super::{decode_semantics, selected_semantic_sections};
    use crate::semantic::codec::decoding::decode_selected_semantic_graph;
    use crate::semantic::codec::{encode_semantics, encode_validated_semantics};
    use crate::test_support::{local_by_kind, package_interface_export_bundle};
    use crate::{
        InterfaceCallFacts, InterfaceCallableParameterDefault, InterfaceCallableSignature,
        InterfaceDeclarationTemplate, InterfaceDeclaredType, InterfaceGenericDeclaration,
        InterfaceGenericSubstitutionId, InterfaceMalformedCause, InterfacePredicateDefinition,
        InterfaceRuntimeRequirement, InterfaceSectionTag, InterfaceSemanticRecordKind, InterfaceSemantics,
        InterfaceSymbolReference, InterfaceType, InterfaceTypeId, InterfaceTypeRepresentation,
        InterfaceValidationContext, InterfaceValidationError, InterfaceValidationField, PackageInterfaceSurface,
        ValidatedInterfaceSection,
    };

    fn decode_semantic_graph(
        sections: &[ValidatedInterfaceSection<'_>],
        surface: &PackageInterfaceSurface,
        owner: InterfaceSymbolId,
        kind: InterfaceSemanticRecordKind,
    ) -> Result<InterfaceSemantics, InterfaceValidationError> {
        decode_selected_semantic_graph(sections, surface, owner, kind)
            .map(|semantics| semantics.expect("the owner must have a requested record"))
    }

    #[test]
    fn implementation_record_decoding_ignores_unrelated_template_bytes() {
        let (surface, owner, mut sections) = implementation_fixture();

        section_mut(&mut sections, InterfaceSectionTag::DeclarationTemplates).2.clear();

        let decoded = decode_semantic_graph(
            &owned_section_views(&sections),
            &surface,
            owner,
            InterfaceSemanticRecordKind::Implementation,
        )
        .unwrap_or_else(|error| panic!("implementation record must decode: {error:?}"));

        assert_eq!(decoded.implementations().len(), 1);
        assert_eq!(decoded.constraints().len(), 1);
        assert_eq!(decoded.target_dependencies().len(), 1);

        assert_eq!(
            decoded.target_dependencies()[0].owner(),
            &InterfaceSymbolReference::Local(owner)
        );

        assert!(decoded.declaration_templates().is_empty());
        assert!(decoded.callable_contracts().is_empty());
    }

    #[test]
    fn implementation_record_decoding_ignores_unrelated_semantic_records() {
        const UNRELATED_RECORDS: &[(InterfaceSectionTag, usize)] = &[
            (InterfaceSectionTag::SemanticTypes, 4),
            (InterfaceSectionTag::Constants, 0),
            (InterfaceSectionTag::Contracts, 1),
            (InterfaceSectionTag::Implementations, 0),
            (InterfaceSectionTag::Implementations, 1),
        ];

        for &(tag, table_index) in UNRELATED_RECORDS {
            let (surface, owner, mut sections) = implementation_fixture();

            let section = section_mut(&mut sections, tag);

            append_record(&mut section.2, table_index, &[u8::MAX]);
            section.1 += 1;

            let decoded = decode_semantic_graph(
                &owned_section_views(&sections),
                &surface,
                owner,
                InterfaceSemanticRecordKind::Implementation,
            )
            .unwrap_or_else(|error| {
                panic!("unrelated record in {tag:?} table {table_index} must be ignored: {error:?}")
            });

            assert_eq!(decoded.types().len(), 1);
            assert_eq!(decoded.constant_values().len(), 1);
            assert_eq!(decoded.constraints().len(), 1);
            assert_eq!(decoded.implementations().len(), 1);

            assert!(decode_semantics(&owned_section_views(&sections), &surface,).is_err());
        }
    }

    #[test]
    fn implementation_record_decoding_rejects_missing_header() {
        let bundle = package_interface_export_bundle();
        let surface = bundle.surface().clone();

        let InterfaceSymbolReference::Local(owner) = local_by_kind(&surface, SymbolKind::NamedTraitImplementation)
        else {
            panic!("test implementation must be local");
        };

        let semantics = bundle.semantics().clone().with_implementations([], []);

        let sections = semantic_sections(&semantics, &surface);

        assert_eq!(
            decode_semantic_graph(
                &owned_section_views(&sections),
                &surface,
                owner,
                InterfaceSemanticRecordKind::Implementation,
            ),
            Err(crate::semantic::codec::broken_declaration_rule(
                bray_diagnostics::DiagnosticInterfaceDeclarationRule::DirectoryRecordMissing,
                Some(bray_diagnostics::DiagnosticInterfaceSemanticSubject::Declaration(owner.raw())),
            ))
        );
    }

    #[test]
    fn exact_record_decoding_is_independent_of_request_order() {
        let (surface, owner, sections) = implementation_fixture();

        let sections = owned_section_views(&sections);

        let forward_implementation =
            decode_semantic_graph(&sections, &surface, owner, InterfaceSemanticRecordKind::Implementation);

        let forward_constraint =
            decode_semantic_graph(&sections, &surface, owner, InterfaceSemanticRecordKind::GenericConstraint);

        let reverse_constraint =
            decode_semantic_graph(&sections, &surface, owner, InterfaceSemanticRecordKind::GenericConstraint);

        let reverse_implementation =
            decode_semantic_graph(&sections, &surface, owner, InterfaceSemanticRecordKind::Implementation);

        assert_eq!(forward_implementation, reverse_implementation);
        assert_eq!(forward_constraint, reverse_constraint);
    }

    #[test]
    fn runtime_requirements_round_trip_and_decode_as_exact_owner_semantics() {
        let bundle = package_interface_export_bundle();
        let surface = bundle.surface().clone();
        let owner = local_by_kind(&surface, SymbolKind::Function);

        let semantics = bundle
            .semantics()
            .clone()
            .with_runtime_requirements([runtime_requirement(owner.clone())]);

        let sections = semantic_sections(&semantics, &surface);
        let views = owned_section_views(&sections);

        assert_eq!(decode_semantics(&views, &surface), Ok(semantics.clone()));

        let InterfaceSymbolReference::Local(owner_id) = owner else {
            panic!("test runtime requirement owner must be local");
        };

        let selected_tags = selected_semantic_sections(InterfaceSemanticRecordKind::Runtime);

        let selected_views = views
            .iter()
            .copied()
            .filter(|section| selected_tags.contains(&section.tag()))
            .collect::<Vec<_>>();

        let decoded = decode_semantic_graph(&selected_views, &surface, owner_id, InterfaceSemanticRecordKind::Runtime)
            .unwrap_or_else(|error| panic!("runtime requirement must decode: {error:?}"));

        assert_eq!(decoded.runtime_requirements(), semantics.runtime_requirements());

        assert!(decoded.types().is_empty());
        assert!(decoded.callable_contracts().is_empty());
    }

    #[test]
    fn runtime_requirements_reject_private_product_selection_semantics() {
        let bundle = package_interface_export_bundle();
        let surface = bundle.surface();
        let owner = local_by_kind(surface, SymbolKind::Function);

        let Some(runtime) = RuntimeIdentity::try_new("bray.runtime.test") else {
            panic!("test runtime identity must be valid");
        };

        for (requirements, rule) in [
            (
                runtime_requirements(
                    Some(runtime),
                    [],
                    Some(ProtectedFrameAbiVersions::uniform(RuntimeAbiVersion::new(1, 0))),
                ),
                bray_diagnostics::DiagnosticInterfaceDeclarationRule::RuntimeRequirementRuntime,
            ),
            (
                runtime_requirements(
                    None,
                    [RuntimeAbiRole::TaskStart],
                    Some(ProtectedFrameAbiVersions::uniform(RuntimeAbiVersion::new(1, 0))),
                ),
                bray_diagnostics::DiagnosticInterfaceDeclarationRule::RuntimeRequirementRoles,
            ),
        ] {
            let semantics = bundle
                .semantics()
                .clone()
                .with_runtime_requirements([InterfaceRuntimeRequirement::new(
                    owner.clone(),
                    [ProtectedAsyncFrameId::new([31; 32])],
                    requirements,
                )]);

            assert_eq!(
                encode_semantics(&semantics, surface),
                Err(declaration_rule_error(
                    InterfaceSemanticRecordKind::Runtime,
                    rule,
                    declaration_of(&owner)
                ))
            );
        }
    }

    #[test]
    fn runtime_requirements_reject_mismatched_frame_contracts() {
        let bundle = package_interface_export_bundle();
        let surface = bundle.surface();
        let owner = local_by_kind(surface, SymbolKind::Function);
        let abi = RuntimeAbiVersion::new(1, 0);

        let subject = declaration_of(&owner);

        let cases = [
            (
                InterfaceRuntimeRequirement::new(
                    owner.clone(),
                    [],
                    runtime_requirements(None, [], Some(ProtectedFrameAbiVersions::uniform(abi))),
                ),
                bray_diagnostics::DiagnosticInterfaceDeclarationRule::FrameAbiWithoutFrames,
            ),
            (
                InterfaceRuntimeRequirement::new(
                    owner,
                    [ProtectedAsyncFrameId::new([37; 32])],
                    runtime_requirements(None, [], None),
                ),
                bray_diagnostics::DiagnosticInterfaceDeclarationRule::FramesWithoutFrameAbi,
            ),
        ];

        for (requirement, rule) in cases {
            let semantics = bundle.semantics().clone().with_runtime_requirements([requirement]);

            assert_eq!(
                encode_semantics(&semantics, surface),
                Err(declaration_rule_error(InterfaceSemanticRecordKind::Runtime, rule, subject))
            );
        }
    }

    #[test]
    fn type_representations_reject_invalid_storage_shapes() {
        let bundle = package_interface_export_bundle();
        let surface = bundle.surface();
        let structure = local_by_kind(surface, SymbolKind::Struct);

        let invalid_type = InterfaceTypeRepresentation::with_storage(
            structure.clone(),
            DeclaredStorageShape::Structure(
                [DeclaredStructStorageMember::new(
                    DeclaredStructStorageField::Hidden(
                        SymbolName::try_new("hidden").expect("the name is an identifier"),
                    ),
                    InterfaceTypeId::new(u32::MAX),
                )]
                .into(),
            ),
        );

        let structure_subject = declaration_of(&structure);
        let invalid_kind = InterfaceTypeRepresentation::with_storage(structure, DeclaredStorageShape::Union([].into()));

        let representation_error = |cause| InterfaceValidationError::Malformed {
            context: InterfaceValidationContext::SemanticRecord {
                kind: InterfaceSemanticRecordKind::TypeRepresentation,
                index: 0,
            },
            cause,
        };

        for (representation, cause) in [
            (
                invalid_type,
                InterfaceMalformedCause::InvalidReference {
                    field: InterfaceValidationField::Type,
                    index: u64::from(u32::MAX),
                    available: 5,
                },
            ),
            (
                invalid_kind,
                InterfaceMalformedCause::DeclarationRule {
                    rule: bray_diagnostics::DiagnosticInterfaceDeclarationRule::UnionShapeOnStruct,
                    subject: structure_subject,
                },
            ),
        ] {
            let semantics = bundle.semantics().clone().with_type_representations([representation]);

            assert_eq!(encode_semantics(&semantics, surface), Err(representation_error(cause)));
        }
    }

    #[test]
    fn declaration_semantics_decode_through_exact_narrow_sections() {
        let bundle = package_interface_export_bundle();
        let surface = bundle.surface().clone();

        let InterfaceSymbolReference::Local(callable) = local_by_kind(&surface, SymbolKind::Function) else {
            panic!("test callable must be local");
        };

        let InterfaceSymbolReference::Local(parameter) = local_by_kind(&surface, SymbolKind::CallableParameter) else {
            panic!("test callable parameter must be local");
        };

        let predicate_owners = [
            (SymbolKind::Predicate, true),
            (SymbolKind::TraitPredicateMember, false),
            (SymbolKind::TraitPredicateFulfillment, false),
        ];

        let sections = semantic_sections(bundle.semantics(), &surface);
        let sections = owned_section_views(&sections);

        let signature =
            decode_semantic_graph(&sections, &surface, callable, InterfaceSemanticRecordKind::CallableSignature)
                .unwrap_or_else(|error| panic!("callable signature must decode: {error:?}"));

        let generic =
            decode_semantic_graph(&sections, &surface, callable, InterfaceSemanticRecordKind::GenericDeclaration)
                .unwrap_or_else(|error| panic!("generic declaration must decode: {error:?}"));

        let default = decode_semantic_graph(
            &sections,
            &surface,
            parameter,
            InterfaceSemanticRecordKind::CallableParameterDefault,
        )
        .unwrap_or_else(|error| panic!("callable default must decode: {error:?}"));

        assert_eq!(signature.callable_signatures().len(), 1);
        assert!(signature.callable_signatures()[0].signature().has_body());

        assert_eq!(
            signature.callable_signatures()[0].signature().clauses().borrows(),
            Some(
                [AccessPath::new(
                    AccessPathRoot::Parameter(SymbolOrdinal::new(0)),
                    []
                )]
                .as_slice()
            )
        );

        assert_eq!(
            signature.callable_signatures()[0].signature().clauses().writes(),
            Some(
                [
                    AccessPath::new(AccessPathRoot::EveryStatic, []),
                    AccessPath::new(AccessPathRoot::External, []),
                    AccessPath::new(
                        AccessPathRoot::Parameter(SymbolOrdinal::new(0)),
                        [
                            AccessPathStep::Range(Some(AccessPathBound::Literal(2)), None),
                            AccessPathStep::Element(AccessPathBound::Path(
                                AccessPath::new(AccessPathRoot::Parameter(SymbolOrdinal::new(0)), []).into(),
                            )),
                        ],
                    ),
                ]
                .as_slice()
            )
        );

        assert_eq!(signature.types().len(), 3);
        assert_eq!(signature.constant_terms().len(), 1);
        assert_eq!(generic.generic_declarations().len(), 1);
        assert_eq!(generic.constraints().len(), 1);
        assert_eq!(default.callable_parameter_defaults().len(), 1);
        assert!(default.types().is_empty());
        assert!(default.constant_terms().is_empty());

        for (kind, is_trusted) in predicate_owners {
            let InterfaceSymbolReference::Local(owner) = local_by_kind(&surface, kind) else {
                panic!("test predicate must be local");
            };

            let predicate =
                decode_semantic_graph(&sections, &surface, owner, InterfaceSemanticRecordKind::PredicateDefinition)
                    .unwrap_or_else(|error| panic!("predicate definition must decode: {error:?}"));

            let definition = predicate
                .predicate_definitions()
                .iter()
                .find(|definition| definition.signature().owner() == InterfaceSymbolReference::Local(owner))
                .unwrap_or_else(|| panic!("the requested predicate must decode"));

            assert_eq!(definition.signature().is_trusted(), is_trusted);

            let is_defined = kind == SymbolKind::TraitPredicateFulfillment;

            assert_eq!(matches!(definition.state(), PredicateDefinitionState::Defined(_)), is_defined);
            assert_eq!(predicate.predicate_definitions().len(), 1);
            assert_eq!(predicate.declaration_templates().len(), usize::from(is_defined));
        }
    }

    #[test]
    fn predicate_definition_states_reject_incompatible_authority() {
        let bundle = package_interface_export_bundle();
        let surface = bundle.surface();
        let base = bundle.semantics();

        // An opaque predicate must be trusted and a defined one must not. A required one can be either.
        for (invalid_index, definition) in base.predicate_definitions().iter().enumerate() {
            if matches!(definition.state(), PredicateDefinitionState::Required) {
                continue;
            }

            let is_trusted = definition.signature().is_trusted();

            let InterfaceSymbolReference::Local(owner) = definition.signature().owner() else {
                panic!("test predicates must be local");
            };

            let mut definitions = base.predicate_definitions().to_vec();

            definitions[invalid_index] = InterfacePredicateDefinition::new(
                PredicateSignatureTemplate::new(definition.signature().owner(), [], !is_trusted),
                *definition.state(),
            );

            let invalid = base.clone().with_declarations(
                base.callable_signatures().iter().cloned(),
                base.generic_declarations().iter().cloned(),
                base.callable_parameter_defaults().iter().cloned(),
                definitions,
            );

            assert_eq!(
                encode_semantics(&invalid, surface),
                Err(InterfaceValidationError::Malformed {
                    context: InterfaceValidationContext::SemanticRecord {
                        kind: InterfaceSemanticRecordKind::PredicateDefinition,
                        index: invalid_index as u64,
                    },
                    cause: InterfaceMalformedCause::DeclarationRule {
                        rule: if is_trusted {
                            bray_diagnostics::DiagnosticInterfaceDeclarationRule::PredicateDefinitionUntrusted
                        } else {
                            bray_diagnostics::DiagnosticInterfaceDeclarationRule::PredicateDefinitionTrusted
                        },
                        subject: Some(bray_diagnostics::DiagnosticInterfaceSemanticSubject::Declaration(owner.raw())),
                    },
                })
            );
        }
    }

    #[test]
    fn declared_types_decode_with_their_transitive_type_graph() {
        let bundle = package_interface_export_bundle();
        let surface = bundle.surface().clone();

        let InterfaceSymbolReference::Local(owner) = local_by_kind(&surface, SymbolKind::Struct) else {
            panic!("test structure must be local");
        };

        let semantics = bundle.semantics().clone().with_declared_types([InterfaceDeclaredType::new(
            InterfaceSymbolReference::Local(owner),
            InterfaceTypeId::new(1),
        )]);

        let sections = semantic_sections(&semantics, &surface);
        let sections = owned_section_views(&sections);

        let decoded = decode_semantic_graph(&sections, &surface, owner, InterfaceSemanticRecordKind::DeclaredType)
            .unwrap_or_else(|error| panic!("declared type must decode: {error:?}"));

        assert_eq!(decoded.declared_types().len(), 1);
        assert_eq!(decoded.types().len(), 1);

        // The selected type keeps the ID that it has in the whole interface.
        assert_eq!(decoded.declared_types()[0].ty(), InterfaceTypeId::new(1));
        assert_eq!(decoded.types.get(1), decoded.types().first());

        assert!(matches!(
            decoded.types()[0],
            InterfaceType::Named {
                substitution,
                ..
            } if substitution == InterfaceGenericSubstitutionId::new(0)
        ));
    }

    #[test]
    fn absent_generic_declarations_decode_as_no_semantics() {
        let bundle = package_interface_export_bundle();
        let surface = bundle.surface().clone();

        let InterfaceSymbolReference::Local(owner) = local_by_kind(&surface, SymbolKind::Struct) else {
            panic!("test structure must be local");
        };

        let sections = semantic_sections(bundle.semantics(), &surface);
        let sections = owned_section_views(&sections);

        let decoded =
            decode_selected_semantic_graph(&sections, &surface, owner, InterfaceSemanticRecordKind::GenericDeclaration);

        assert_eq!(decoded, Ok(None));
    }

    #[test]
    fn predicate_definition_decoding_rejects_opaque_state_with_definition_template() {
        let bundle = package_interface_export_bundle();
        let surface = bundle.surface().clone();
        let semantics = bundle.semantics();

        let opaque_owner = local_by_kind(&surface, SymbolKind::Predicate);

        let InterfaceSymbolReference::Local(owner) = opaque_owner.clone() else {
            panic!("test predicate must be local");
        };

        let mut declarations = semantics.declaration_templates().to_vec();

        let definition = declarations
            .iter_mut()
            .find(|template| template.kind() == CheckedTemplateKind::PredicateDefinition)
            .unwrap_or_else(|| panic!("test predicate definition template must be present"));

        *definition =
            InterfaceDeclarationTemplate::new(opaque_owner, definition.ordinal(), definition.template().clone());

        declarations.sort();

        let invalid = semantics.clone().with_templates(declarations);

        let sections = encode_validated_semantics(&invalid)
            .into_iter()
            .map(crate::EncodedSemanticSection::into_parts)
            .collect::<Vec<_>>();

        let decoded = decode_semantic_graph(
            &owned_section_views(&sections),
            &surface,
            owner,
            InterfaceSemanticRecordKind::PredicateDefinition,
        );

        assert_eq!(
            decoded,
            Err(crate::semantic::codec::broken_template_rule(
                bray_diagnostics::DiagnosticInterfaceTemplateRule::PredicateTemplateCount,
                Some(bray_diagnostics::DiagnosticInterfaceSemanticSubject::Declaration(owner.raw())),
            ))
        );
    }

    #[test]
    fn callable_signature_decoding_ignores_corrupt_unrelated_contract_records() {
        let bundle = package_interface_export_bundle();
        let surface = bundle.surface().clone();
        let base = bundle.semantics();

        let mut sections = semantic_sections(base, &surface);

        let InterfaceSymbolReference::Local(callable) = local_by_kind(&surface, SymbolKind::Function) else {
            panic!("test callable must be local");
        };

        let contracts = section_mut(&mut sections, InterfaceSectionTag::Contracts);
        let unrelated_constraint = record_range(&contracts.2, 0, 0);

        contracts.2[unrelated_constraint.start] = UNKNOWN_TAG;

        let signature = decode_semantic_graph(
            &owned_section_views(&sections),
            &surface,
            callable,
            InterfaceSemanticRecordKind::CallableSignature,
        )
        .unwrap_or_else(|error| panic!("callable signature must decode: {error:?}"));

        assert_eq!(signature.callable_signatures().len(), 1);

        assert!(decode_semantics(&owned_section_views(&sections), &surface,).is_err());
    }

    #[test]
    fn declaration_section_format_versions_are_rejected_before_record_decoding() {
        const VERSIONED_SECTIONS: &[InterfaceSectionTag] = &[
            InterfaceSectionTag::DeclarationSemantics,
            InterfaceSectionTag::DeclarationTemplates,
        ];

        for &tag in VERSIONED_SECTIONS {
            let bundle = package_interface_export_bundle();
            let surface = bundle.surface().clone();
            let mut sections = semantic_sections(bundle.semantics(), &surface);
            let section = section_mut(&mut sections, tag);

            section.2[0] = UNKNOWN_TAG;

            let expected = match tag {
                InterfaceSectionTag::DeclarationSemantics => {
                    crate::semantic::codec::DECLARATION_SEMANTICS_FORMAT_VERSION
                }
                InterfaceSectionTag::DeclarationTemplates => {
                    crate::semantic::codec::DECLARATION_TEMPLATE_FORMAT_VERSION
                }
                _ => unreachable!(),
            };

            assert_eq!(
                decode_semantics(&owned_section_views(&sections), &surface,),
                Err(crate::semantic::codec::malformed(InterfaceMalformedCause::ValueMismatch {
                    field: InterfaceValidationField::FormatRevision,
                    expected: u64::from(expected),
                    actual: u64::from(UNKNOWN_TAG),
                })),
                "{tag:?}"
            );
        }
    }

    #[test]
    fn declaration_record_validation_rejects_surface_mismatches() {
        let bundle = package_interface_export_bundle();
        let surface = bundle.surface();
        let base = bundle.semantics();
        let signature = &base.callable_signatures()[0];

        let invalid_signature = InterfaceCallableSignature::new(
            signature.owner().clone(),
            CallableSignatureTemplate::new(
                InterfaceTypeId::new(0),
                signature.signature().receiver(),
                signature.signature().parameters().iter().cloned(),
                *signature.signature().result(),
            )
            .with_body(signature.signature().has_body()),
        );

        let invalid_signature_semantics = base.clone().with_declarations(
            [invalid_signature],
            base.generic_declarations().iter().cloned(),
            base.callable_parameter_defaults().iter().cloned(),
            base.predicate_definitions().iter().cloned(),
        );

        assert_eq!(
            encode_semantics(&invalid_signature_semantics, surface,),
            Err(declaration_rule_error(
                InterfaceSemanticRecordKind::CallableSignature,
                bray_diagnostics::DiagnosticInterfaceDeclarationRule::SignatureTypeNotCallable,
                Some(bray_diagnostics::DiagnosticInterfaceSemanticSubject::Type(0)),
            ))
        );

        let element_of_first = |index: AccessPath<_>| {
            AccessPath::new(
                AccessPathRoot::Parameter(SymbolOrdinal::new(0)),
                [AccessPathStep::Element(AccessPathBound::Path(index.into()))],
            )
        };

        let missing = AccessPath::new(AccessPathRoot::Parameter(SymbolOrdinal::new(u32::MAX)), []);

        for path in [
            missing.clone(),
            AccessPath::new(AccessPathRoot::EveryStatic, []),
            element_of_first(missing.clone()),
            element_of_first(AccessPath::new(AccessPathRoot::EveryStatic, [])),
            element_of_first(element_of_first(missing)),
        ] {
            let invalid_borrow = InterfaceCallableSignature::new(
                signature.owner().clone(),
                signature
                    .signature()
                    .clone()
                    .with_clauses(AccessClauses::new(Some(Arc::from([path])), None, [], [])),
            );

            let invalid_borrow_semantics = base.clone().with_declarations(
                [invalid_borrow],
                base.generic_declarations().iter().cloned(),
                base.callable_parameter_defaults().iter().cloned(),
                base.predicate_definitions().iter().cloned(),
            );

            assert_eq!(
                encode_semantics(&invalid_borrow_semantics, surface,),
                Err(declaration_rule_error(
                    InterfaceSemanticRecordKind::CallableSignature,
                    bray_diagnostics::DiagnosticInterfaceDeclarationRule::SignatureAccessPathRoot,
                    declaration_of(signature.owner()),
                ))
            );
        }

        let generic = &base.generic_declarations()[0];

        let reversed_generic =
            InterfaceGenericDeclaration::new(generic.owner().clone(), generic.parameters().iter().rev().cloned());

        let reversed_generic_semantics = base.clone().with_declarations(
            base.callable_signatures().iter().cloned(),
            [reversed_generic],
            base.callable_parameter_defaults().iter().cloned(),
            base.predicate_definitions().iter().cloned(),
        );

        assert_eq!(
            encode_semantics(&reversed_generic_semantics, surface,),
            Err(declaration_rule_error(
                InterfaceSemanticRecordKind::GenericDeclaration,
                bray_diagnostics::DiagnosticInterfaceDeclarationRule::GenericParametersMismatch,
                declaration_of(generic.owner()),
            ))
        );

        let default = &base.callable_parameter_defaults()[0];

        let absent_default = InterfaceCallableParameterDefault::new(default.parameter().clone(), false);

        let absent_default_semantics = base.clone().with_declarations(
            base.callable_signatures().iter().cloned(),
            base.generic_declarations().iter().cloned(),
            [absent_default],
            base.predicate_definitions().iter().cloned(),
        );

        assert_eq!(
            encode_semantics(&absent_default_semantics, surface,),
            Err(declaration_rule_error(
                InterfaceSemanticRecordKind::CallableParameterDefault,
                bray_diagnostics::DiagnosticInterfaceDeclarationRule::ProviderWithoutDefault,
                declaration_of(default.parameter()),
            ))
        );
    }

    #[test]
    fn call_facts_lead_only_to_statics() {
        let bundle = package_interface_export_bundle();
        let surface = bundle.surface();
        let base = bundle.semantics();

        let facts = CallFacts::new([], 1, false).with_outside_borrows([AccessPath::new(
            AccessPathRoot::Parameter(SymbolOrdinal::new(0)),
            [],
        )]);

        let record = InterfaceCallFacts::new(base.callable_signatures()[0].owner().clone(), facts);

        assert_eq!(
            encode_semantics(&base.clone().with_call_facts([record]), surface,),
            Err(declaration_rule_error(
                InterfaceSemanticRecordKind::CallFacts,
                bray_diagnostics::DiagnosticInterfaceDeclarationRule::SignatureAccessPathRoot,
                None,
            ))
        );
    }

    #[test]
    fn referenced_implementation_corruption_fails_deterministically() {
        let (surface, owner, mut sections) = implementation_fixture();

        let section = section_mut(&mut sections, InterfaceSectionTag::Implementations);
        let implementation = record_range_with_local_owner(&section.2, 0, owner);

        section.2[implementation.start] = UNKNOWN_TAG;

        let decode = || {
            decode_semantic_graph(
                &owned_section_views(&sections),
                &surface,
                owner,
                InterfaceSemanticRecordKind::Implementation,
            )
        };

        let first = decode();
        let second = decode();

        assert_eq!(first, second);

        assert_eq!(
            first,
            Err(InterfaceValidationError::Malformed {
                context: InterfaceValidationContext::Record {
                    section: InterfaceSectionTag::Implementations,
                    index: 1,
                },
                cause: InterfaceMalformedCause::InvalidDiscriminant {
                    field: InterfaceValidationField::SymbolReferenceShape,
                    actual: u64::from(UNKNOWN_TAG),
                },
            })
        );
    }

    #[test]
    fn referenced_transitive_record_corruption_fails_deterministically() {
        let (surface, owner, mut sections) = implementation_fixture();

        let section = section_mut(&mut sections, InterfaceSectionTag::SemanticTypes);
        let subject_type = record_range(&section.2, 4, 1);

        section.2[subject_type.start] = UNKNOWN_TAG;

        let decode = || {
            decode_semantic_graph(
                &owned_section_views(&sections),
                &surface,
                owner,
                InterfaceSemanticRecordKind::Implementation,
            )
        };

        let first = decode();
        let second = decode();

        assert_eq!(first, second);

        assert_eq!(
            first,
            Err(InterfaceValidationError::Malformed {
                context: InterfaceValidationContext::Record {
                    section: InterfaceSectionTag::SemanticTypes,
                    index: 1,
                },
                cause: InterfaceMalformedCause::InvalidDiscriminant {
                    field: InterfaceValidationField::Type,
                    actual: u64::from(UNKNOWN_TAG),
                },
            })
        );
    }

    #[test]
    fn narrow_decoding_ignores_the_ends_of_unrelated_records() {
        let (surface, owner, mut sections) = implementation_fixture();

        let decode_implementation = |sections: &[OwnedSection]| {
            decode_semantic_graph(
                &owned_section_views(sections),
                &surface,
                owner,
                InterfaceSemanticRecordKind::Implementation,
            )
        };

        let expected = decode_implementation(&sections);

        let section = section_mut(&mut sections, InterfaceSectionTag::SemanticTypes);

        for _ in 0..2 {
            append_record(&mut section.2, 4, &[u8::MAX]);
            section.1 += 1;
        }

        let unrelated = record_directory_entry(&section.2, 4, 2);

        section.2[unrelated].copy_from_slice(&u32::MAX.to_le_bytes());

        assert!(expected.is_ok());
        assert_eq!(decode_implementation(&sections), expected);

        assert_eq!(
            decode_semantics(&owned_section_views(&sections), &surface),
            Err(InterfaceValidationError::Malformed {
                context: InterfaceValidationContext::Record {
                    section: InterfaceSectionTag::SemanticTypes,
                    index: 2,
                },
                cause: InterfaceMalformedCause::OrderingViolation {
                    field: InterfaceValidationField::RecordOffset,
                    previous: 7,
                    actual: u64::from(u32::MAX),
                },
            })
        );
    }

    #[test]
    fn a_lookup_reads_only_the_directory_entries_of_its_symbol() {
        let (surface, owner, mut sections) = implementation_fixture();

        let decode = |sections: &[OwnedSection], owner| {
            decode_selected_semantic_graph(
                &owned_section_views(sections),
                &surface,
                owner,
                InterfaceSemanticRecordKind::GenericConstraint,
            )
        };

        let expected = decode(&sections, owner);

        let directory = section_mut(&mut sections, InterfaceSectionTag::SemanticRecordDirectory);
        let damaged = u32::try_from(directory.1).expect("the fixture has few symbols");

        append_record(&mut directory.2, 0, &[u8::MAX]);
        directory.1 += 1;

        assert!(expected.is_ok());
        assert_eq!(decode(&sections, owner), expected);
        assert!(decode(&sections, InterfaceSymbolId::new(damaged)).is_err());

        // The directory ends with the last symbol that owns a record.
        assert_eq!(decode(&sections, InterfaceSymbolId::new(damaged + 1)), Ok(None));
        assert!(decode_semantics(&owned_section_views(&sections), &surface).is_err());
    }

    #[test]
    fn records_of_other_packages_are_rejected() {
        let bundle = package_interface_export_bundle();

        let semantics = bundle.semantics().clone().with_target_dependencies(
            [],
            [crate::InterfaceAbiDependency::new(
                InterfaceSymbolReference::Dependency {
                    dependency: crate::DependencyInterfaceId::new(0),
                    key: crate::test_support::module_key(
                        bray_symbols::PackageIdentity::try_new("example.dependency")
                            .expect("test package must be valid"),
                        "module",
                    ),
                },
                bray_symbols::CallableAbi::C,
            )],
        );

        assert_eq!(
            encode_semantics(&semantics, bundle.surface()),
            Err(InterfaceValidationError::Malformed {
                context: InterfaceValidationContext::SemanticRecord {
                    kind: InterfaceSemanticRecordKind::Abi,
                    index: 0
                },
                cause: InterfaceMalformedCause::Unsupported {
                    field: InterfaceValidationField::SymbolReferenceShape
                },
            })
        );
    }

    fn implementation_fixture() -> (PackageInterfaceSurface, InterfaceSymbolId, Vec<OwnedSection>) {
        let bundle = package_interface_export_bundle();
        let surface = bundle.surface().clone();

        let InterfaceSymbolReference::Local(owner) = local_by_kind(&surface, SymbolKind::NamedTraitImplementation)
        else {
            panic!("test implementation must be local");
        };

        let sections = semantic_sections(bundle.semantics(), &surface);

        (surface, owner, sections)
    }

    fn semantic_sections(semantics: &InterfaceSemantics, surface: &PackageInterfaceSurface) -> Vec<OwnedSection> {
        encode_semantics(semantics, surface)
            .unwrap_or_else(|error| panic!("test semantics must encode: {error:?}"))
            .into_iter()
            .map(crate::EncodedSemanticSection::into_parts)
            .collect()
    }

    fn runtime_requirement(owner: InterfaceSymbolReference) -> InterfaceRuntimeRequirement {
        InterfaceRuntimeRequirement::new(
            owner,
            [
                ProtectedAsyncFrameId::new([23; 32]),
                ProtectedAsyncFrameId::new([29; 32]),
            ],
            runtime_requirements(None, [], Some(ProtectedFrameAbiVersions::uniform(RuntimeAbiVersion::new(1, 0)))),
        )
    }

    fn runtime_requirements<const R: usize>(
        runtime: Option<RuntimeIdentity>,
        roles: [RuntimeAbiRole; R],
        frame_abi: Option<ProtectedFrameAbiVersions>,
    ) -> RuntimeRequirements {
        let Some(target) = TargetIdentity::try_new("x86_64-unknown-linux-gnu") else {
            panic!("test target identity must be valid");
        };

        let Some(panic_abi) = PanicAbiIdentity::try_new("bray.panic.test") else {
            panic!("test panic ABI identity must be valid");
        };

        let abi = RuntimeAbiVersion::new(1, 0);

        RuntimeRequirements::new(
            runtime,
            abi,
            frame_abi,
            target,
            panic_abi,
            roles,
            [
                RuntimeCapability::CooperativeExecution,
                RuntimeCapability::MainThreadLane,
            ],
            [ExecutionLaneRequirement::MainThread],
        )
    }

    fn declaration_rule_error(
        kind: InterfaceSemanticRecordKind,
        rule: bray_diagnostics::DiagnosticInterfaceDeclarationRule,
        subject: Option<bray_diagnostics::DiagnosticInterfaceSemanticSubject>,
    ) -> InterfaceValidationError {
        InterfaceValidationError::Malformed {
            context: InterfaceValidationContext::SemanticRecord { kind, index: 0 },
            cause: InterfaceMalformedCause::DeclarationRule { rule, subject },
        }
    }

    fn declaration_of(
        reference: &InterfaceSymbolReference,
    ) -> Option<bray_diagnostics::DiagnosticInterfaceSemanticSubject> {
        match reference {
            InterfaceSymbolReference::Local(symbol) => {
                Some(bray_diagnostics::DiagnosticInterfaceSemanticSubject::Declaration(symbol.raw()))
            }
            _ => panic!("test symbol must be local"),
        }
    }

    fn section_mut(sections: &mut [OwnedSection], tag: InterfaceSectionTag) -> &mut OwnedSection {
        sections
            .iter_mut()
            .find(|section| section.0 == tag)
            .unwrap_or_else(|| panic!("test semantic section must exist"))
    }
}
