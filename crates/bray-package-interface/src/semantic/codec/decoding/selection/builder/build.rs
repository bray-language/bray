use bray_diagnostics::{DiagnosticInterfaceDeclarationRule as Rule, DiagnosticInterfaceSemanticSubject as Subject};
use std::collections::BTreeSet;
use std::sync::Arc;

use bray_symbols::{SemanticReference, SemanticValue};

use bray_symbols::InterfaceSymbolId;

use super::tables::SelectedTables;
use crate::semantic::codec::common::SemanticDecodeContext;
use crate::semantic::codec::decoding::selection::model::SelectedRecords;
use crate::semantic::codec::decoding::selection::remap::{
    remap_selected_checked_template, remap_selected_records, remap_selected_template_values,
};
use crate::semantic::codec::decoding::{bundle, directory};
use crate::semantic::model::{
    InterfaceCheckedTemplate, InterfaceSemanticRecord, InterfaceSemanticRecordKind, InterfaceSemantics, InterfaceType,
};
use crate::{
    InterfaceIds, InterfaceSectionTag, InterfaceSymbolReference, InterfaceValidationError, PackageInterfaceSurface,
    ValidatedInterfaceSection,
};

/// Returns nothing for an owner without records of the kind.
pub(in crate::semantic::codec::decoding) fn decode_selected_record_graph(
    sections: &[ValidatedInterfaceSection<'_>],
    surface: &PackageInterfaceSurface,
    owner: InterfaceSymbolId,
    kind: InterfaceSemanticRecordKind,
    mut context: SemanticDecodeContext,
) -> Result<Option<InterfaceSemantics>, InterfaceValidationError> {
    let limits = context.limits();
    let directory = read_directory(sections, &mut context)?;
    let requested = requested_records(&directory, owner, kind)?;

    if requested.is_empty() {
        return Ok(None);
    }

    let tables = SelectedTables::read(sections, kind, &mut context)?;
    let mut builder = SelectionBuilder::new(tables, context, owner, &directory);

    for record in requested {
        builder.enqueue(record);
    }

    builder.include_pending_records()?;
    builder.include_execution_signature_contracts()?;

    let semantics = remap_selected_records(builder.records)?;

    semantics.validate(surface, limits)?;

    Ok(Some(semantics))
}

/// Decodes the closure of the interface values that one executable template references.
pub(in crate::semantic::codec::decoding) fn decode_selected_template_values(
    sections: &[ValidatedInterfaceSection<'_>],
    surface: &PackageInterfaceSurface,
    owner: InterfaceSymbolId,
    references: &crate::ExecutableTemplateReferences,
    context: SemanticDecodeContext,
) -> Result<(InterfaceSemantics, crate::ExecutableTemplateSlots), InterfaceValidationError> {
    use crate::implementation::TemplateTable;

    let limits = context.limits();

    let records = select_values(sections, owner, context, |builder| {
        for (table, record) in [
            (TemplateTable::Type, PendingRecord::Type as fn(u32) -> PendingRecord),
            (TemplateTable::ConstantValue, PendingRecord::ConstantValue),
            (TemplateTable::ConstantTerm, PendingRecord::ConstantTerm),
            (TemplateTable::Substitution, PendingRecord::Substitution),
            (TemplateTable::TraitApplication, PendingRecord::TraitApplication),
            (TemplateTable::ImplementationInstance, PendingRecord::ImplementationInstance),
        ] {
            for &slot in references.slots(table) {
                builder.enqueue(record(slot));
            }
        }

        builder.include_pending_records()
    })?;

    let (semantics, slots) = remap_selected_template_values(records)?;

    semantics.validate(surface, limits)?;

    Ok((semantics, slots))
}

/// Decodes the closure of the interface values that one checked template references. The returned template refers to
/// these values.
pub(in crate::semantic::codec::decoding) fn decode_selected_checked_template(
    sections: &[ValidatedInterfaceSection<'_>],
    surface: &PackageInterfaceSurface,
    owner: InterfaceSymbolId,
    template: &InterfaceCheckedTemplate,
    context: SemanticDecodeContext,
) -> Result<(InterfaceSemantics, InterfaceCheckedTemplate), InterfaceValidationError> {
    let limits = context.limits();

    let records = select_values(sections, owner, context, |builder| {
        builder.include_value(template);

        builder.include_pending_records()
    })?;

    let (semantics, template) = remap_selected_checked_template(records, template)?;

    semantics.validate(surface, limits)?;

    Ok((semantics, template))
}

/// Selects no records but values. Every selection reads their tables.
const VALUE_SELECTION: InterfaceSemanticRecordKind = InterfaceSemanticRecordKind::GenericConstraint;

fn select_values(
    sections: &[ValidatedInterfaceSection<'_>],
    owner: InterfaceSymbolId,
    mut context: SemanticDecodeContext,
    include: impl FnOnce(&mut SelectionBuilder<'_, '_>) -> Result<(), InterfaceValidationError>,
) -> Result<SelectedRecords, InterfaceValidationError> {
    let directory = read_directory(sections, &mut context)?;
    let tables = SelectedTables::read(sections, VALUE_SELECTION, &mut context)?;
    let mut builder = SelectionBuilder::new(tables, context, owner, &directory);

    include(&mut builder)?;

    Ok(builder.records)
}

fn read_directory(
    sections: &[ValidatedInterfaceSection<'_>],
    context: &mut SemanticDecodeContext,
) -> Result<Arc<[InterfaceSemanticRecord]>, InterfaceValidationError> {
    let directory = bundle::required_section(sections, InterfaceSectionTag::SemanticRecordDirectory)?;

    directory::decode_semantic_directory(directory, context.limits(), context)
}

/// Finds the records that a request for one kind starts with. A symbol can lack a record of an optional kind.
fn requested_records(
    directory: &[InterfaceSemanticRecord],
    owner: InterfaceSymbolId,
    kind: InterfaceSemanticRecordKind,
) -> Result<Vec<PendingRecord>, InterfaceValidationError> {
    use InterfaceSectionTag as Section;
    use InterfaceSemanticRecordKind as Kind;

    let reference = InterfaceSymbolReference::Local(owner);
    let all = |kind, section| owned_records(directory, &reference, kind, section);
    let one = |section| one_owned_record(directory, &reference, kind, section);
    let optional = |kind, section| optional_owned_record(directory, &reference, kind, section);

    let mut records = Vec::new();

    match kind {
        Kind::GenericConstraint => {
            records.extend(all(kind, Section::Contracts)?.map(PendingRecord::Constraint));
        }
        Kind::GenericDeclaration => {
            records.extend(all(Kind::GenericConstraint, Section::Contracts)?.map(PendingRecord::Constraint));
            records.extend(optional(kind, Section::DeclarationSemantics)?.map(PendingRecord::GenericDeclaration));
        }
        Kind::Implementation => {
            records.extend(all(Kind::GenericConstraint, Section::Contracts)?.map(PendingRecord::Constraint));
            records.push(PendingRecord::Implementation(one(Section::Implementations)?));
            records.extend(all(Kind::TargetProperty, Section::TargetDependencies)?.map(PendingRecord::Target));
        }
        Kind::CallableSignature => {
            records.push(PendingRecord::CallableSignature(one(Section::DeclarationSemantics)?, owner));
        }
        Kind::CallableContracts => {
            records.push(PendingRecord::CallableContract(one(Section::Contracts)?, owner));
        }
        Kind::CallFacts => {
            records.extend(optional(kind, Section::Contracts)?.map(PendingRecord::CallFacts));
        }
        Kind::TypeRequirements => {
            records.extend(optional(kind, Section::Contracts)?.map(PendingRecord::TypeRequirements));
        }
        Kind::TraitRefinement => {
            records.extend(optional(kind, Section::Contracts)?.map(PendingRecord::TraitRefinement));
        }
        Kind::GenericNeeds => {
            records.extend(optional(kind, Section::Contracts)?.map(PendingRecord::GenericNeeds));
        }
        Kind::DeclaredType => {
            records.push(PendingRecord::DeclaredType(one(Section::DeclarationSemantics)?));
        }
        Kind::CallableParameterDefault => {
            records.push(PendingRecord::CallableParameterDefault(one(Section::DeclarationSemantics)?));
        }
        // Validation pairs the definition of a predicate with its template.
        Kind::PredicateDefinition => {
            records.push(PendingRecord::PredicateDefinition(one(Section::DeclarationSemantics)?));

            records.extend(
                all(Kind::DeclarationTemplate, Section::DeclarationTemplates)?.map(PendingRecord::DeclarationTemplate),
            );
        }
        Kind::DeclarationTemplate => {
            records.extend(
                optional(Kind::PredicateDefinition, Section::DeclarationSemantics)?
                    .map(PendingRecord::PredicateDefinition),
            );

            records.extend(all(kind, Section::DeclarationTemplates)?.map(PendingRecord::DeclarationTemplate));
        }
        Kind::TypeRepresentation => {
            records.extend(all(kind, Section::DeclarationSemantics)?.map(PendingRecord::TypeRepresentation));
        }
        Kind::TargetProperty => {
            records.extend(all(kind, Section::TargetDependencies)?.map(PendingRecord::Target));
        }
        Kind::Abi => records.push(PendingRecord::Abi(one(Section::TargetDependencies)?)),
        Kind::Runtime => records.push(PendingRecord::Runtime(one(Section::TargetDependencies)?)),
    }

    Ok(records)
}

fn owned_records(
    directory: &[InterfaceSemanticRecord],
    owner: &InterfaceSymbolReference,
    kind: InterfaceSemanticRecordKind,
    section: InterfaceSectionTag,
) -> Result<impl ExactSizeIterator<Item = u32>, InterfaceValidationError> {
    let entries = directory::records_for_owner(directory, owner, kind);

    if entries.iter().any(|entry| entry.section() != section) {
        return Err(directory_rule(Rule::DirectoryRecordSection, owner));
    }

    Ok(entries.iter().map(InterfaceSemanticRecord::record))
}

fn optional_owned_record(
    directory: &[InterfaceSemanticRecord],
    owner: &InterfaceSymbolReference,
    kind: InterfaceSemanticRecordKind,
    section: InterfaceSectionTag,
) -> Result<Option<u32>, InterfaceValidationError> {
    let mut records = owned_records(directory, owner, kind, section)?;

    if records.len() > 1 {
        return Err(directory_rule(Rule::DirectoryRecordDuplicate, owner));
    }

    Ok(records.next())
}

fn one_owned_record(
    directory: &[InterfaceSemanticRecord],
    owner: &InterfaceSymbolReference,
    kind: InterfaceSemanticRecordKind,
    section: InterfaceSectionTag,
) -> Result<u32, InterfaceValidationError> {
    optional_owned_record(directory, owner, kind, section)?
        .ok_or_else(|| directory_rule(Rule::DirectoryRecordMissing, owner))
}

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
pub(super) enum PendingRecord {
    Constraint(u32),
    CallableSignature(u32, InterfaceSymbolId),
    CallableContract(u32, InterfaceSymbolId),
    CallFacts(u32),
    TypeRequirements(u32),
    TraitRefinement(u32),
    GenericNeeds(u32),
    GenericDeclaration(u32),
    CallableParameterDefault(u32),
    PredicateDefinition(u32),
    DeclaredType(u32),
    TypeRepresentation(u32),
    Implementation(u32),
    Target(u32),
    Abi(u32),
    Runtime(u32),
    Substitution(u32),
    TraitApplication(u32),
    CallableInstance(u32),
    ImplementationInstance(u32),
    Type(u32),
    ConstantValue(u32),
    ConstantTerm(u32),
    DeclarationTemplate(u32),
}

pub(super) struct SelectionBuilder<'bytes, 'records> {
    pub(super) tables: SelectedTables<'bytes>,
    pub(super) context: SemanticDecodeContext,
    pub(super) owner: InterfaceSymbolReference,
    pending: Vec<PendingRecord>,
    scheduled: BTreeSet<PendingRecord>,
    pub(super) records: SelectedRecords,
    directory: &'records [InterfaceSemanticRecord],
}

impl<'bytes, 'records> SelectionBuilder<'bytes, 'records> {
    fn new(
        tables: SelectedTables<'bytes>,
        context: SemanticDecodeContext,
        owner: InterfaceSymbolId,
        directory: &'records [InterfaceSemanticRecord],
    ) -> Self {
        Self {
            tables,
            context,
            owner: InterfaceSymbolReference::Local(owner),
            pending: Vec::new(),
            scheduled: BTreeSet::new(),
            records: SelectedRecords::new(),
            directory,
        }
    }

    /// Execution validation pairs a signature whose callable type carries execution
    /// behavior with its owner's contract, which can reach further proof targets.
    fn include_execution_signature_contracts(&mut self) -> Result<(), InterfaceValidationError> {
        loop {
            let owners = self
                .records
                .callable_signatures
                .values()
                .values()
                .filter_map(|signature| {
                    let InterfaceSymbolReference::Local(owner) = signature.owner else {
                        return None;
                    };

                    let Some(InterfaceType::Callable(callable)) =
                        self.records.types.values().get(&signature.signature.callable_type().raw())
                    else {
                        return None;
                    };

                    callable.phase_behaviors().promises_execution().then_some(owner)
                })
                .collect::<Vec<_>>();

            for owner in owners {
                self.enqueue_owned_record(owner, InterfaceSemanticRecordKind::CallableContracts)?;
            }

            if self.pending.is_empty() {
                return Ok(());
            }

            self.include_pending_records()?;
        }
    }

    pub(super) fn enqueue(&mut self, record: PendingRecord) {
        if self.scheduled.insert(record) {
            self.pending.push(record);
        }
    }

    fn include_pending_records(&mut self) -> Result<(), InterfaceValidationError> {
        while let Some(record) = self.pending.pop() {
            match record {
                PendingRecord::Constraint(index) => self.include_constraint(index)?,
                PendingRecord::CallableSignature(index, owner) => {
                    self.include_callable_signature(index, owner)?;
                }
                PendingRecord::CallableContract(index, owner) => {
                    self.include_callable_contract(index, owner)?;
                }
                PendingRecord::CallFacts(index) => self.include_call_facts(index)?,
                PendingRecord::TypeRequirements(index) => self.include_type_requirements(index)?,
                PendingRecord::TraitRefinement(index) => self.include_trait_refinement(index)?,
                PendingRecord::GenericNeeds(index) => self.include_generic_needs(index)?,
                PendingRecord::GenericDeclaration(index) => {
                    self.include_generic_declaration(index)?;
                }
                PendingRecord::CallableParameterDefault(index) => {
                    self.include_callable_parameter_default(index)?;
                }
                PendingRecord::PredicateDefinition(index) => self.include_predicate_definition(index)?,
                PendingRecord::DeclaredType(index) => self.include_declared_type(index)?,
                PendingRecord::TypeRepresentation(index) => self.include_type_representation(index)?,
                PendingRecord::Implementation(index) => self.include_implementation(index)?,
                PendingRecord::Target(index) => self.include_target(index)?,
                PendingRecord::Abi(index) => self.include_abi(index)?,
                PendingRecord::Runtime(index) => self.include_runtime(index)?,
                PendingRecord::Substitution(index) => self.include_substitution(index)?,
                PendingRecord::TraitApplication(index) => self.include_trait_application(index)?,
                PendingRecord::CallableInstance(index) => self.include_callable_instance(index)?,
                PendingRecord::ImplementationInstance(index) => {
                    self.include_implementation_instance(index)?;
                }
                PendingRecord::Type(index) => self.include_type(index)?,
                PendingRecord::ConstantValue(index) => self.include_constant_value(index)?,
                PendingRecord::ConstantTerm(index) => self.include_constant_term(index)?,
                PendingRecord::DeclarationTemplate(index) => self.include_declaration_template(index)?,
            }
        }

        Ok(())
    }

    /// Schedules the single signature or contract record owned by a local callable.
    pub(super) fn enqueue_owned_record(
        &mut self,
        owner: InterfaceSymbolId,
        kind: InterfaceSemanticRecordKind,
    ) -> Result<(), InterfaceValidationError> {
        let (section, record): (_, fn(u32, InterfaceSymbolId) -> PendingRecord) = match kind {
            InterfaceSemanticRecordKind::CallableSignature => {
                (InterfaceSectionTag::DeclarationSemantics, PendingRecord::CallableSignature)
            }
            InterfaceSemanticRecordKind::CallableContracts => {
                (InterfaceSectionTag::Contracts, PendingRecord::CallableContract)
            }
            _ => unreachable!("only callable signatures and contracts join an execution proof graph"),
        };

        let index = one_owned_record(self.directory, &InterfaceSymbolReference::Local(owner), kind, section)?;

        self.enqueue(record(index, owner));

        Ok(())
    }

    /// Reports a broken directory rule for the selected owner.
    pub(super) fn directory_rule(&self, rule: Rule) -> InterfaceValidationError {
        directory_rule(rule, &self.owner)
    }

    /// Schedules every record that a semantic value refers to.
    pub(super) fn include_value(&mut self, value: &impl SemanticValue<InterfaceIds>) {
        value.references(|reference| {
            let record = match reference {
                SemanticReference::Type(id) => PendingRecord::Type(id.raw()),
                SemanticReference::ConstantValue(id) => PendingRecord::ConstantValue(id.raw()),
                SemanticReference::ConstantTerm(id) => PendingRecord::ConstantTerm(id.raw()),
                SemanticReference::Substitution(id) => PendingRecord::Substitution(id.raw()),
                SemanticReference::TraitApplication(id) => PendingRecord::TraitApplication(id.raw()),
                SemanticReference::CallableInstance(id) => PendingRecord::CallableInstance(id.raw()),
                SemanticReference::ImplementationInstance(id) => PendingRecord::ImplementationInstance(id.raw()),
                SemanticReference::ImplementationRequirement((subject, application)) => {
                    self.enqueue(PendingRecord::Type(subject.raw()));

                    PendingRecord::TraitApplication(application.raw())
                }
                SemanticReference::StaticReference(selection) => return self.include_value(&selection),
                SemanticReference::Symbol(_) => return,
            };

            self.enqueue(record);
        });
    }
}

/// Reports a broken directory rule that concerns one owner.
pub(super) fn directory_rule(rule: Rule, owner: &InterfaceSymbolReference) -> InterfaceValidationError {
    let subject = match owner {
        InterfaceSymbolReference::Local(symbol) => Some(Subject::Declaration(symbol.raw())),
        InterfaceSymbolReference::Dependency { .. } | InterfaceSymbolReference::CompilerKnown(_) => None,
    };

    crate::semantic::codec::broken_declaration_rule(rule, subject)
}
