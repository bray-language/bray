use super::super::model::{InterfaceSemanticRecordKind, InterfaceSemantics};
use super::model::{InterfaceSemanticCommitError, InterfaceSemanticIdRemap};
use super::remap::{commit_fragment, normalize_records};

/// Commits declaration-owned semantic fragments onto one package-wide value table.
///
/// The caller supplies fragments in stable symbol order. Package-level implementation,
/// compatibility, runtime, and provenance records belong in `base`.
pub fn commit_interface_semantic_fragments(
    mut base: InterfaceSemantics,
    fragments: impl IntoIterator<Item = (InterfaceSemantics, InterfaceSemanticIdRemap)>,
) -> Result<InterfaceSemantics, InterfaceSemanticCommitError> {
    for (fragment, remap) in fragments {
        let fragment = commit_fragment(fragment, &remap)?;

        base.constraints.extend(fragment.constraints);
        base.callable_contracts.extend(fragment.callable_contracts);
        base.call_facts.extend(fragment.call_facts);
        base.type_requirements.extend(fragment.type_requirements);
        base.trait_refinements.extend(fragment.trait_refinements);
        base.generic_needs.extend(fragment.generic_needs);
        base.callable_signatures.extend(fragment.callable_signatures);
        base.generic_declarations.extend(fragment.generic_declarations);
        base.callable_parameter_defaults.extend(fragment.callable_parameter_defaults);
        base.predicate_definitions.extend(fragment.predicate_definitions);
        base.declared_types.extend(fragment.declared_types);
        base.type_representations.extend(fragment.type_representations);
        base.declaration_templates.extend(fragment.declaration_templates);
    }

    normalize_records(
        &mut base.constraints,
        InterfaceSemanticRecordKind::GenericConstraint,
        |left, right| left.owner == right.owner && left.constraint.ordinal() == right.constraint.ordinal(),
        |record| record.owner.clone(),
    )?;

    normalize_records(
        &mut base.callable_contracts,
        InterfaceSemanticRecordKind::CallableContracts,
        |left, right| left.owner == right.owner,
        |record| record.owner.clone(),
    )?;

    normalize_records(
        &mut base.call_facts,
        InterfaceSemanticRecordKind::CallFacts,
        |left, right| left.owner == right.owner,
        |record| record.owner.clone(),
    )?;

    normalize_records(
        &mut base.type_requirements,
        InterfaceSemanticRecordKind::TypeRequirements,
        |left, right| left.owner == right.owner,
        |record| record.owner.clone(),
    )?;

    normalize_records(
        &mut base.trait_refinements,
        InterfaceSemanticRecordKind::TraitRefinement,
        |left, right| left.owner == right.owner,
        |record| record.owner.clone(),
    )?;

    normalize_records(
        &mut base.generic_needs,
        InterfaceSemanticRecordKind::GenericNeeds,
        |left, right| left.owner == right.owner,
        |record| record.owner.clone(),
    )?;

    normalize_records(
        &mut base.callable_signatures,
        InterfaceSemanticRecordKind::CallableSignature,
        |left, right| left.owner == right.owner,
        |record| record.owner.clone(),
    )?;

    normalize_records(
        &mut base.generic_declarations,
        InterfaceSemanticRecordKind::GenericDeclaration,
        |left, right| left.owner == right.owner,
        |record| record.owner.clone(),
    )?;

    normalize_records(
        &mut base.callable_parameter_defaults,
        InterfaceSemanticRecordKind::CallableParameterDefault,
        |left, right| left.parameter == right.parameter,
        |record| record.parameter.clone(),
    )?;

    normalize_records(
        &mut base.predicate_definitions,
        InterfaceSemanticRecordKind::PredicateDefinition,
        |left, right| left.signature().owner() == right.signature().owner(),
        |record| record.signature().owner(),
    )?;

    normalize_records(
        &mut base.declared_types,
        InterfaceSemanticRecordKind::DeclaredType,
        |left, right| left.owner == right.owner,
        |record| record.owner.clone(),
    )?;

    normalize_records(
        &mut base.type_representations,
        InterfaceSemanticRecordKind::TypeRepresentation,
        |left, right| left.subject() == right.subject(),
        |record| record.subject(),
    )?;

    normalize_records(
        &mut base.declaration_templates,
        InterfaceSemanticRecordKind::DeclarationTemplate,
        |left, right| left.owner() == right.owner() && left.kind() == right.kind() && left.ordinal() == right.ordinal(),
        |record| record.owner.clone(),
    )?;

    Ok(base)
}
