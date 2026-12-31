use std::collections::BTreeMap;

use bray_bound_tree::BoundUnitKey;
use bray_checker::semantic_unit_context;
use bray_checker::{CheckerUnitView, ConstantChecker, ConstantForm, ConstantTermInput, DefaultConstantChecker};
use bray_declarations::SyntaxAnchor;
use bray_diagnostics::DiagnosticBag;
use bray_package_interface::{
    InterfaceConstantTermId, InterfaceConstantValueId, InterfaceGenericSubstitutionId,
    InterfaceImplementationInstanceId, InterfaceSymbolReference, InterfaceTraitApplicationId, InterfaceTypeId,
};
use bray_source::{SourceVersion, TextSpan};
use bray_symbols::{
    AnySymbolId, ConstantTermData, ConstantTermId, ConstantValueId, GenericSubstitutionId, ImplementationInstanceId,
    ImplementationRequirementKey, TraitApplicationId, TypeId,
};

use super::super::PackageInterfaceExportError;
use crate::compilation::Compilation;
use crate::compilation::checker::{CompilationCheckerContext, checker_result};
use crate::fact::FactQueryError;

use super::context::{CheckedConstantExpression, SemanticExporter};

pub(super) struct ExecutableTemplateExporter<'export, 'compilation> {
    pub(super) semantic: &'export mut SemanticExporter<'compilation>,
    pub(super) nested: &'export BTreeMap<BoundUnitKey, bray_ir::MirExecutableTemplateId>,
}

impl<'export, 'compilation> ExecutableTemplateExporter<'export, 'compilation> {
    pub(super) const fn new(
        semantic: &'export mut SemanticExporter<'compilation>,
        nested: &'export BTreeMap<BoundUnitKey, bray_ir::MirExecutableTemplateId>,
    ) -> Self {
        Self { semantic, nested }
    }
}

impl bray_package_interface::ExecutableTemplateEncodeContext for ExecutableTemplateExporter<'_, '_> {
    type Error = PackageInterfaceExportError;

    fn source_text(&self, source: SyntaxAnchor) -> (TextSpan, SourceVersion) {
        self.semantic.compilation.anchor_text(source)
    }

    fn type_id(&mut self, id: TypeId) -> Result<InterfaceTypeId, Self::Error> {
        self.semantic.type_id(id)
    }

    fn constant_value_id(&mut self, id: ConstantValueId) -> Result<InterfaceConstantValueId, Self::Error> {
        self.semantic.constant_value_id(id)
    }

    fn constant_term_id(&mut self, id: ConstantTermId) -> Result<InterfaceConstantTermId, Self::Error> {
        self.semantic.constant_term_id(id)
    }

    fn substitution_id(&mut self, id: GenericSubstitutionId) -> Result<InterfaceGenericSubstitutionId, Self::Error> {
        self.semantic.substitution_id(id)
    }

    fn trait_application_id(&mut self, id: TraitApplicationId) -> Result<InterfaceTraitApplicationId, Self::Error> {
        self.semantic.trait_application_id(id)
    }

    fn stated_requirement(
        &self,
        requirement: ImplementationRequirementKey,
    ) -> Result<ImplementationRequirementKey, Self::Error> {
        self.semantic.stated_requirement(requirement)
    }

    fn stated_member_use(
        &self,
        member: GenericSubstitutionId,
        requirement: ImplementationRequirementKey,
    ) -> Result<GenericSubstitutionId, Self::Error> {
        self.semantic.stated_member_use(member, requirement)
    }

    fn implementation_instance_id(
        &mut self,
        id: ImplementationInstanceId,
    ) -> Result<InterfaceImplementationInstanceId, Self::Error> {
        self.semantic.implementation_instance_id(id)
    }

    fn symbol_reference(&mut self, id: AnySymbolId) -> Result<InterfaceSymbolReference, Self::Error> {
        self.semantic.symbol_reference(id)
    }

    fn nested_executable_id(&mut self, key: &BoundUnitKey) -> Result<bray_ir::MirExecutableTemplateId, Self::Error> {
        self.nested.get(key).copied().ok_or_else(|| {
            super::super::export_contract_error(
                super::super::PackageInterfaceExportContract::MissingNestedExecutableTemplate,
            )
        })
    }
}

pub(super) fn index(length: usize) -> Result<u32, PackageInterfaceExportError> {
    u32::try_from(length).map_err(|_| {
        super::super::capacity_export_error(
            bray_diagnostics::DiagnosticInterfaceCapacity::SemanticTemplateNodes,
            length,
        )
    })
}

pub(super) fn checked_constraint_expression(
    compilation: &Compilation,
    unit: bray_declarations::SyntaxAnchor,
    expression: bray_symbols::DeclarationExpressionTemplate,
) -> Result<CheckedConstantExpression, PackageInterfaceExportError> {
    let cancellation = &compilation.state.cancellation;

    let key = compilation
        .constraint_unit_key(expression.owner(), unit)
        .map_err(super::super::fact_query_export_error)?;

    let bound = compilation
        .bound_unit_with_cancellation(key.clone(), cancellation)
        .map_err(super::super::fact_query_export_error)?;

    let semantics = compilation
        .expression_semantics_with_cancellation(key.clone(), cancellation)
        .map_err(super::super::fact_query_export_error)?;

    let patterns = compilation
        .patterns_with_cancellation(key.clone(), cancellation)
        .map_err(super::super::fact_query_export_error)?;

    let diagnostics = DiagnosticBag::merged_all([
        bound.diagnostics(),
        semantics.diagnostics(),
        patterns.diagnostics(),
    ]);

    if diagnostics.has_errors() {
        return Err(incomplete(expression.owner()));
    }

    let root = bound
        .value()
        .declaration_expression(expression.syntax())
        .ok_or_else(|| incomplete(expression.owner()))?;

    let (references, reference_diagnostics) = compilation
        .symbolic_references(bound.value(), semantics.value().selections(), root, cancellation)
        .map_err(super::super::fact_query_export_error)?;

    if reference_diagnostics.has_errors() {
        return Err(incomplete(expression.owner()));
    }

    let context = CompilationCheckerContext::new(
        compilation
            .binding_context_for(bound.value().key(), cancellation)
            .map_err(super::super::fact_query_export_error)?,
    );

    let semantic_context = semantic_unit_context(context.symbols(), bound.value());

    let request = CheckerUnitView::new(bound.value(), &semantic_context, &context);

    let resolver = crate::compilation::constant::CompilationConstantCallResolver::new(compilation, cancellation);

    let input = ConstantTermInput::for_expression(semantics.value(), root, references, &resolver);

    let checked = checker_result(DefaultConstantChecker.check_constant_term(request, &input))
        .map_err(super::super::fact_query_export_error)?;

    if checked.diagnostics().has_errors() {
        return Err(incomplete(expression.owner()));
    }

    let term = match checked.into_parts().0 {
        ConstantForm::Term(term) => term,
        // No term expresses the predicate, so its code runs once the generic arguments are known.
        ConstantForm::Code(_) => {
            let code = compilation
                .constant_code(&key, cancellation)
                .map_err(super::super::fact_query_export_error)?;

            compilation
                .semantic_value_store()
                .and_then(|values| {
                    values
                        .intern_constant_term(ConstantTermData::Code(code))
                        .map_err(FactQueryError::SemanticValueStore)
                })
                .map_err(super::super::fact_query_export_error)?
        }
    };

    let ty = semantics
        .value()
        .types()
        .expression(root)
        .ok_or_else(|| incomplete(expression.owner()))?
        .ty();

    Ok(CheckedConstantExpression { term, ty })
}

pub(super) fn incomplete(symbol: AnySymbolId) -> PackageInterfaceExportError {
    panic!(
        "export IncompletePublicDeclarationSemantics contract failed: declaration={:?}",
        symbol.kind()
    )
}
