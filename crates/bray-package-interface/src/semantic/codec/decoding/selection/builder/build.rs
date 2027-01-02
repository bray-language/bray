use bray_diagnostics::{DiagnosticInterfaceDeclarationRule as Rule, DiagnosticInterfaceSemanticSubject as Subject};
use std::collections::BTreeSet;

use bray_symbols::{SemanticReference, SemanticValue, SymbolKind};

use bray_symbols::InterfaceSymbolId;

use super::tables::SelectedTables;
use crate::semantic::codec::common::SemanticDecodeContext;
use crate::semantic::codec::decoding::bundle;
use crate::semantic::codec::decoding::directory::SemanticDirectory;
use crate::semantic::codec::decoding::selection::model::SelectedRecords;
use crate::semantic::model::{
    InterfaceCheckedTemplate, InterfaceSemanticRecord, InterfaceSemanticRecordKind, InterfaceSemantics, InterfaceType,
};
use crate::{
    InterfaceIds, InterfaceSectionTag, InterfaceSymbolReference, InterfaceValidationError, PackageInterfaceSurface,
    ValidatedInterfaceSection,
};

/// Returns nothing for an owner without records of the kind.
pub(crate) fn decode_selected_semantic_graph(
    sections: &[ValidatedInterfaceSection<'_>],
    surface: &PackageInterfaceSurface,
    owner: InterfaceSymbolId,
    kind: InterfaceSemanticRecordKind,
) -> Result<Option<InterfaceSemantics>, InterfaceValidationError> {
    let mut context = SemanticDecodeContext::new();
    let directory = read_directory(sections)?;
    let requested = requested_records(&directory, owner, kind, &mut context)?;

    if requested.is_empty() {
        return Ok(None);
    }

    let tables = SelectedTables::read(sections, kind)?;
    let mut builder = SelectionBuilder::new(tables, context, owner, directory, surface);

    for record in requested {
        builder.enqueue(record);
    }

    builder.include_pending_records()?;
    builder.include_execution_signature_contracts()?;

    let semantics = builder.records.into_semantics();

    semantics.validate(surface)?;

    Ok(Some(semantics))
}

/// Decodes the closure of the interface values that one executable template references.
pub(crate) fn decode_selected_template_values(
    sections: &[ValidatedInterfaceSection<'_>],
    surface: &PackageInterfaceSurface,
    owner: InterfaceSymbolId,
    references: &crate::ExecutableTemplateReferences,
) -> Result<InterfaceSemantics, InterfaceValidationError> {
    use crate::implementation::TemplateTable;

    let semantics = select_values(sections, surface, owner, |builder| {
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

    semantics.validate(surface)?;

    Ok(semantics)
}

/// Decodes the closure of the interface values that one checked template references.
pub(crate) fn decode_selected_checked_template(
    sections: &[ValidatedInterfaceSection<'_>],
    surface: &PackageInterfaceSurface,
    owner: InterfaceSymbolId,
    template: &InterfaceCheckedTemplate,
) -> Result<InterfaceSemantics, InterfaceValidationError> {
    let semantics = select_values(sections, surface, owner, |builder| {
        builder.include_value(template);

        builder.include_pending_records()
    })?;

    semantics.validate(surface)?;

    Ok(semantics)
}

/// Selects no records but values. Every selection reads their tables.
const VALUE_SELECTION: InterfaceSemanticRecordKind = InterfaceSemanticRecordKind::GenericConstraint;

fn select_values(
    sections: &[ValidatedInterfaceSection<'_>],
    surface: &PackageInterfaceSurface,
    owner: InterfaceSymbolId,
    include: impl FnOnce(&mut SelectionBuilder<'_>) -> Result<(), InterfaceValidationError>,
) -> Result<InterfaceSemantics, InterfaceValidationError> {
    let directory = read_directory(sections)?;
    let tables = SelectedTables::read(sections, VALUE_SELECTION)?;
    let mut builder = SelectionBuilder::new(tables, SemanticDecodeContext::new(), owner, directory, surface);

    include(&mut builder)?;

    Ok(builder.records.into_semantics())
}

fn read_directory<'bytes>(
    sections: &[ValidatedInterfaceSection<'bytes>],
) -> Result<SemanticDirectory<'bytes>, InterfaceValidationError> {
    SemanticDirectory::read(bundle::required_section(
        sections,
        InterfaceSectionTag::SemanticRecordDirectory,
    )?)
}

/// Finds the records that a request for one kind starts with. A symbol can lack a record of an optional kind.
fn requested_records(
    directory: &SemanticDirectory<'_>,
    owner: InterfaceSymbolId,
    kind: InterfaceSemanticRecordKind,
    context: &mut SemanticDecodeContext,
) -> Result<Vec<PendingRecord>, InterfaceValidationError> {
    use InterfaceSemanticRecordKind as Kind;

    let owned = directory.records_of(owner, context)?;
    let all = |kind| records_of_kind(&owned, kind);
    let one = |kind| one_record(&owned, owner, kind);
    let optional = |kind| optional_record(&owned, owner, kind);

    let mut records = Vec::new();

    match kind {
        Kind::GenericConstraint => {
            records.extend(all(kind).map(PendingRecord::Constraint));
        }
        Kind::GenericDeclaration => {
            records.extend(all(Kind::GenericConstraint).map(PendingRecord::Constraint));
            records.extend(optional(kind)?.map(PendingRecord::GenericDeclaration));
        }
        Kind::Implementation => {
            records.extend(all(Kind::GenericConstraint).map(PendingRecord::Constraint));
            records.push(PendingRecord::GenericDeclaration(one(Kind::GenericDeclaration)?));
            records.push(PendingRecord::Implementation(one(kind)?));
            records.extend(all(Kind::TargetProperty).map(PendingRecord::Target));
        }
        Kind::CallableSignature => {
            records.push(PendingRecord::CallableSignature(one(kind)?, owner));
        }
        Kind::CallableContracts => {
            records.push(PendingRecord::CallableContract(one(kind)?, owner));
        }
        Kind::CallFacts => {
            records.extend(optional(kind)?.map(PendingRecord::CallFacts));
        }
        Kind::TypeRequirements => {
            records.extend(optional(kind)?.map(PendingRecord::TypeRequirements));
        }
        Kind::TraitRefinement => {
            records.extend(optional(kind)?.map(|index| PendingRecord::TraitRefinement(index, owner)));
        }
        Kind::GenericNeeds => {
            records.extend(optional(kind)?.map(PendingRecord::GenericNeeds));
        }
        Kind::DeclaredType => {
            records.push(PendingRecord::DeclaredType(one(kind)?));
        }
        Kind::CallableParameterDefault => {
            records.push(PendingRecord::CallableParameterDefault(one(kind)?));
        }
        // Validation pairs the definition of a predicate with its template.
        Kind::PredicateDefinition => {
            records.push(PendingRecord::PredicateDefinition(one(kind)?));

            records.extend(all(Kind::DeclarationTemplate).map(PendingRecord::DeclarationTemplate));
        }
        Kind::DeclarationTemplate => {
            records.extend(optional(Kind::PredicateDefinition)?.map(PendingRecord::PredicateDefinition));

            records.extend(all(kind).map(PendingRecord::DeclarationTemplate));
        }
        Kind::TypeRepresentation => {
            records.extend(all(kind).map(PendingRecord::TypeRepresentation));
        }
        Kind::TargetProperty => {
            records.extend(all(kind).map(PendingRecord::Target));
        }
        Kind::Abi => records.push(PendingRecord::Abi(one(kind)?)),
        Kind::Runtime => records.push(PendingRecord::Runtime(one(kind)?)),
    }

    Ok(records)
}

fn records_of_kind(owned: &[InterfaceSemanticRecord], kind: InterfaceSemanticRecordKind) -> impl Iterator<Item = u32> {
    owned
        .iter()
        .filter(move |record| record.kind() == kind)
        .map(InterfaceSemanticRecord::record)
}

fn optional_record(
    owned: &[InterfaceSemanticRecord],
    owner: InterfaceSymbolId,
    kind: InterfaceSemanticRecordKind,
) -> Result<Option<u32>, InterfaceValidationError> {
    let mut records = records_of_kind(owned, kind);
    let record = records.next();

    if records.next().is_some() {
        return Err(directory_rule(
            Rule::DirectoryRecordDuplicate,
            &InterfaceSymbolReference::Local(owner),
        ));
    }

    Ok(record)
}

fn one_record(
    owned: &[InterfaceSemanticRecord],
    owner: InterfaceSymbolId,
    kind: InterfaceSemanticRecordKind,
) -> Result<u32, InterfaceValidationError> {
    optional_record(owned, owner, kind)?
        .ok_or_else(|| directory_rule(Rule::DirectoryRecordMissing, &InterfaceSymbolReference::Local(owner)))
}

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
pub(super) enum PendingRecord {
    Constraint(u32),
    CallableSignature(u32, InterfaceSymbolId),
    CallableContract(u32, InterfaceSymbolId),
    CallFacts(u32),
    TypeRequirements(u32),
    TraitRefinement(u32, InterfaceSymbolId),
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

pub(super) struct SelectionBuilder<'bytes> {
    pub(super) tables: SelectedTables<'bytes>,
    pub(super) context: SemanticDecodeContext,
    pub(super) owner: InterfaceSymbolReference,
    pending: Vec<PendingRecord>,
    scheduled: BTreeSet<PendingRecord>,
    pub(super) records: SelectedRecords,
    directory: SemanticDirectory<'bytes>,
    surface: &'bytes PackageInterfaceSurface,
}

impl<'bytes> SelectionBuilder<'bytes> {
    fn new(
        tables: SelectedTables<'bytes>,
        context: SemanticDecodeContext,
        owner: InterfaceSymbolId,
        directory: SemanticDirectory<'bytes>,
        surface: &'bytes PackageInterfaceSurface,
    ) -> Self {
        Self {
            tables,
            context,
            owner: InterfaceSymbolReference::Local(owner),
            pending: Vec::new(),
            scheduled: BTreeSet::new(),
            records: SelectedRecords::new(),
            directory,
            surface,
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
                PendingRecord::TraitRefinement(index, owner) => {
                    self.include_trait_refinement(index, owner)?;
                }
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
        let record: fn(u32, InterfaceSymbolId) -> PendingRecord = match kind {
            InterfaceSemanticRecordKind::CallableSignature => PendingRecord::CallableSignature,
            InterfaceSemanticRecordKind::CallableContracts => PendingRecord::CallableContract,
            _ => unreachable!("only callable signatures and contracts join an execution proof graph"),
        };

        let owned = self.directory.records_of(owner, &mut self.context)?;
        let index = one_record(&owned, owner, kind)?;

        self.enqueue(record(index, owner));

        Ok(())
    }

    /// Schedules what the trait of a callable member refines. Validation needs it to accept a call of a restated member.
    pub(super) fn enqueue_refinement_of_member(
        &mut self,
        callable: &InterfaceSymbolReference,
    ) -> Result<(), InterfaceValidationError> {
        let InterfaceSymbolReference::Local(callable) = callable else {
            return Ok(());
        };

        let Some(member) = self.surface.symbols().symbol(*callable) else {
            return Ok(());
        };

        let (SymbolKind::TraitCallableMember, Some(owner)) = (member.kind(), member.container()) else {
            return Ok(());
        };

        let owned = self.directory.records_of(owner, &mut self.context)?;

        if let Some(index) = optional_record(&owned, owner, InterfaceSemanticRecordKind::TraitRefinement)? {
            self.enqueue(PendingRecord::TraitRefinement(index, owner));
        }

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
