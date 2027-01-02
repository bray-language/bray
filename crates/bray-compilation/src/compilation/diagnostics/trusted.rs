//! Checks which modules are trusted, and why.

use std::collections::{BTreeMap, BTreeSet};

use bray_binder::{BindingQueryContext, NameAccess, SymbolQueryProvider, can_access_symbol};
use bray_bound_tree::BoundReferenceTarget;
use bray_declarations::{
    DeclarationChunk, DeclarationKind, ModulePath, SyntaxAnchor, trusted_modules, unaccepted_trusted_module_diagnostics,
};
use bray_diagnostics::{
    Diagnostic, DiagnosticArg, DiagnosticBag, DiagnosticKind, DiagnosticLabel, DiagnosticLabelKind, DiagnosticName,
    DiagnosticNote, DiagnosticNoteKind, DiagnosticRelatedLocation, DiagnosticRelatedLocationKind, SeverityKind,
};
use bray_source::SourceId;
use bray_symbols::{
    AnySymbolId, ImplementationSubjectQuery, ImplementationSymbolId, ImportedSymbolSkeleton, ModuleContributionGate,
    ModuleOwnerId, ModuleSymbol, ModuleSymbolId, SymbolGraph, SymbolOrigin, SymbolQueryRequest, TypeData,
    TypeExpressionTemplate,
};
use bray_syntax::SyntaxKind;

use crate::compilation::Compilation;
use crate::compilation::binder::{CompilationBindingContext, binding_query_error};
use crate::compilation::checker::CompilationCheckerContext;
use crate::compilation::tooling::declaration_containers;
use crate::fact::{CancellationToken, FactQueryError, QueryPriority};

/// What a module says about its use of internal declarations.
#[derive(Clone, Copy, Debug, Default)]
struct Acknowledgements {
    /// Whether an enabled declaration has an `internal` that acknowledges access.
    enabled: bool,
    /// Whether a declaration that this build leaves out has one. What it names isn't known here.
    left_out: bool,
}

/// The use of an internal declaration of a trusted module of another package.
#[derive(Clone, Copy, Debug)]
struct InternalUse {
    syntax: SyntaxAnchor,
    target: AnySymbolId,
    /// The trusted module that declares the target.
    provider: ModuleSymbolId,
}

impl Compilation {
    /// Reports each module whose headers disagree with its reasons to be trusted, and each trusted module that this
    /// build doesn't accept. `has_errors` tells whether something else is wrong, which can hide a reason.
    ///
    /// This reads the bodies, because a lambda can be trusted and a body can use an internal declaration. The source
    /// graph depends only on the surface.
    pub(in crate::compilation) fn trusted_module_diagnostics(
        &self,
        has_errors: bool,
        cancellation: &CancellationToken,
    ) -> Result<DiagnosticBag, FactQueryError> {
        // A syntax error can hide trusted code or change the name of a module.
        if self.syntax_tree_result().diagnostics().has_errors() {
            return Ok(DiagnosticBag::new());
        }

        let source_graph = self.product_source_graph()?;
        let mut sources = Vec::with_capacity(self.source_count());

        for source in self.sources().iter() {
            let chunk = self
                .declaration_chunk(source.source_id())
                .expect("the declaration chunks match the sources")
                .chunk();

            sources.push((chunk, self.trusted_lambdas(chunk.source_id())?));
        }

        let unaccepted = self.refused_trusted_package().map_or_else(DiagnosticBag::new, |package| {
            unaccepted_trusted_module_diagnostics(sources.iter().map(|(chunk, _)| *chunk), DiagnosticName::of(package))
        });

        let mut modules = trusted_modules(sources.iter().copied(), |part| {
            source_graph
                .contribution_gate(part.syntax_anchor())
                .is_some_and(ModuleContributionGate::is_enabled)
        });

        let acknowledgements = self.internal_acknowledgements(sources.iter().map(|(chunk, _)| *chunk))?;

        modules.without_trusted.retain(|path, _| {
            acknowledgements
                .get(path)
                .is_none_or(|found| !found.left_out && !(found.enabled && has_errors))
        });

        let outside = self.internal_use_diagnostics(&acknowledgements, &mut modules.without_trusted, cancellation)?;
        let without_trusted = DiagnosticBag::from(modules.without_trusted.into_values().collect::<Vec<_>>());

        Ok(unaccepted
            .merged(&modules.ordinary_with_trusted)
            .merged(&without_trusted)
            .merged(&outside))
    }

    /// Returns what each module with an acknowledgement says about its use of internal declarations.
    fn internal_acknowledgements<'source>(
        &self,
        chunks: impl Iterator<Item = &'source DeclarationChunk>,
    ) -> Result<BTreeMap<&'source ModulePath, Acknowledgements>, FactQueryError> {
        let declarations = self.product_source_graph()?.declarations();
        let mut modules = BTreeMap::<_, Acknowledgements>::new();

        for chunk in chunks {
            let expressions = self.internal_uses(chunk.source_id())?;
            let containers = declaration_containers(declarations, chunk.source_id());

            for part in chunk.module_parts() {
                let usings = part
                    .declarations()
                    .iter()
                    .filter(|declaration| declaration.surface().acknowledges_internal_use())
                    .map(|declaration| declaration.syntax_anchor());

                // The expressions are in source order.
                let expressions = part.declarations().iter().flat_map(|declaration| {
                    let range = declaration.syntax_anchor().full_range();

                    let first =
                        expressions.partition_point(|expression| expression.full_range().start() < range.start());

                    expressions[first..]
                        .iter()
                        .copied()
                        .take_while(move |expression| range.contains_range(expression.full_range()))
                });

                for acknowledgement in usings.chain(expressions) {
                    let found = modules.entry(part.path()).or_default();

                    let is_enabled = containers
                        .innermost(acknowledgement)
                        .is_some_and(|declaration| declaration.kind() != DeclarationKind::Module);

                    if is_enabled {
                        found.enabled = true;
                    } else {
                        found.left_out = true;
                    }
                }
            }
        }

        Ok(modules)
    }

    /// Reports each ordinary module that uses an internal declaration of another package's trusted module. Takes each
    /// trusted module that uses one out of `without_trusted`.
    fn internal_use_diagnostics(
        &self,
        acknowledgements: &BTreeMap<&ModulePath, Acknowledgements>,
        without_trusted: &mut BTreeMap<ModulePath, Diagnostic>,
        cancellation: &CancellationToken,
    ) -> Result<DiagnosticBag, FactQueryError> {
        if !acknowledgements.values().any(|found| found.enabled) {
            return Ok(DiagnosticBag::new());
        }

        let symbols = self.symbol_graph()?;
        let declarations = self.product_source_graph()?.declarations();
        let binder = self.binding_context(cancellation)?;

        let Some(imported) = binder.imported_symbols().map_err(binding_query_error)? else {
            return Ok(DiagnosticBag::new());
        };

        let mut modules = BTreeMap::new();

        for module in symbols
            .modules()
            .iter()
            .filter(|module| module.origin() == SymbolOrigin::Source)
        {
            let first = module
                .module_parts()
                .first()
                .and_then(|part| declarations.module_part(*part))
                .expect("a module of the sources has a part");

            let path = declarations
                .container(first.module_container())
                .and_then(|container| container.module_path())
                .expect("a module without a syntax error has a path");

            let needs_answer = !module.is_trusted() || without_trusted.contains_key(path);

            if needs_answer && acknowledgements.get(path).is_some_and(|found| found.enabled) {
                modules.insert(module.id(), (module, path, first));
            }
        }

        let uses = self.internal_uses_of(modules.values().map(|(module, ..)| *module), imported, cancellation)?;
        let mut diagnostics = DiagnosticBag::new();

        for (module, found) in uses {
            let (module, path, first) = modules[&module];

            if module.is_trusted() {
                without_trusted.remove(path);

                continue;
            }

            let span = found.syntax.span();

            diagnostics.add(
                Diagnostic::new(DiagnosticKind::DeclarationInternalUseOutsideTrustedModule, SeverityKind::Error)
                    .with_primary_span(span)
                    .with_arg(DiagnosticArg::referenced_name(internal_name(&binder, imported, found.target)?))
                    .with_arg(DiagnosticArg::declaration_name(module_name(imported, found.provider)))
                    .with_label(DiagnosticLabel::primary(DiagnosticLabelKind::TrustedDeclaration, span))
                    .with_related_location(DiagnosticRelatedLocation::new(
                        DiagnosticRelatedLocationKind::OrdinaryModule,
                        first.syntax_anchor().span(),
                    ))
                    .with_note(DiagnosticNote::new(DiagnosticNoteKind::AddTrustedForInternalUse)),
            );
        }

        Ok(diagnostics)
    }

    /// Returns the first use of an internal declaration of another package's trusted module in each of the modules that
    /// has one.
    fn internal_uses_of<'symbols>(
        &self,
        modules: impl Iterator<Item = &'symbols ModuleSymbol>,
        imported: &ImportedSymbolSkeleton,
        cancellation: &CancellationToken,
    ) -> Result<BTreeMap<ModuleSymbolId, InternalUse>, FactQueryError> {
        let symbols = self.symbol_graph()?;
        let declarations = self.product_source_graph()?.declarations();
        let mut identities = BTreeSet::new();
        let mut sources = BTreeSet::new();

        for module in modules {
            identities.insert(module.id());

            for part in module.module_parts() {
                sources.insert(declarations.module_part(*part).expect("module part is declared").source_id());
            }
        }

        let sources = sources.into_iter().collect::<Vec<_>>();

        let mut found = self
            .check_each(&sources, cancellation, |source| {
                self.internal_uses_in(*source, symbols, imported, cancellation)
            })?
            .concat();

        found.extend(self.internal_implementations(symbols, imported, cancellation)?);

        // The first use of each module comes last and stays. A declaration says more than the module on the way to it.
        found.sort_by_key(|(_, found)| {
            let is_module = matches!(found.target, AnySymbolId::Module(_));
            let start = found.syntax.full_range().start();

            std::cmp::Reverse((is_module, found.syntax.source_id(), start, found.target))
        });

        Ok(found.into_iter().filter(|(module, _)| identities.contains(module)).collect())
    }

    /// Returns each reference of one source to an internal declaration of another package's trusted module, with the
    /// module around the reference.
    fn internal_uses_in(
        &self,
        source: SourceId,
        symbols: &SymbolGraph,
        imported: &ImportedSymbolSkeleton,
        cancellation: &CancellationToken,
    ) -> Result<Vec<(ModuleSymbolId, InternalUse)>, FactQueryError> {
        let binder = self.binding_context(cancellation)?;
        let containers = declaration_containers(self.product_source_graph()?.declarations(), source);
        let mut uses = Vec::new();

        self.visit_references(source, cancellation, QueryPriority::Background, &mut |target, syntax| {
            let BoundReferenceTarget::Surface(target) = target else {
                return Ok(());
            };

            let Some(provider) = trusted_provider(&binder, symbols, imported, target)? else {
                return Ok(());
            };

            let syntax = syntax();

            // The compiler writes the calls that build a template, and nothing in the source names them.
            if matches!(
                syntax.syntax_kind(),
                SyntaxKind::TemplateExpression | SyntaxKind::TemplateValue | SyntaxKind::TemplateOptions
            ) {
                return Ok(());
            }

            if let Some(declaration) = containers.innermost(syntax) {
                let module = self.source_module_for_declaration(symbols, declaration)?.id();

                uses.push((module, InternalUse { syntax, target, provider }));
            }

            Ok(())
        })?;

        Ok(uses)
    }

    /// Returns the internal implementations of trusted modules that the `using internal` declarations bring in. No name
    /// shows where the package needs one, so bringing it in counts as its use. The implementation of an internal type
    /// doesn't count, because only a use of the type leads to it.
    fn internal_implementations(
        &self,
        symbols: &SymbolGraph,
        imported: &ImportedSymbolSkeleton,
        cancellation: &CancellationToken,
    ) -> Result<Vec<(ModuleSymbolId, InternalUse)>, FactQueryError> {
        let binder = self.binding_context(cancellation)?;
        let declarations = self.product_source_graph()?.declarations();
        let participation = self.participating_implementations(cancellation)?;
        let mut uses = Vec::new();

        for participant in participation.value().implementations() {
            let usings = participant.evidence().using_declarations();
            let target = participant.implementation().into_any();

            if usings.is_empty() {
                continue;
            }

            let Some(provider) = trusted_provider(&binder, symbols, imported, target)? else {
                continue;
            };

            if let Some(subject) = implementation_subject(&binder, participant.implementation())?
                && trusted_provider(&binder, symbols, imported, subject)?.is_some()
            {
                continue;
            }

            for syntax in usings.iter().copied() {
                let containers = declaration_containers(declarations, syntax.source_id());
                let declaration = containers.innermost(syntax).expect("a using declaration is declared");
                let module = self.source_module_for_declaration(symbols, declaration)?.id();

                uses.push((module, InternalUse { syntax, target, provider }));
            }
        }

        Ok(uses)
    }
}

/// Returns the trusted module that declares a symbol of another package, when access to the symbol has to be
/// acknowledged. A member of an internal type is as internal as the type, whichever module declares the member.
fn trusted_provider(
    binder: &CompilationBindingContext<'_>,
    symbols: &SymbolGraph,
    imported: &ImportedSymbolSkeleton,
    target: AnySymbolId,
) -> Result<Option<ModuleSymbolId>, FactQueryError> {
    if symbols.symbol_origin(target).is_some() {
        return Ok(None);
    }

    if let Some(provider) = trusted_module_of_internal(symbols, imported, target) {
        return Ok(Some(provider));
    }

    let Some(AnySymbolId::InherentImplementation(implementation)) = imported.containing_symbol(target) else {
        return Ok(None);
    };

    let subject = implementation_subject(binder, implementation.into())?;

    Ok(subject.and_then(|subject| trusted_module_of_internal(symbols, imported, subject)))
}

/// Returns the declared type that an implementation is for.
fn implementation_subject(
    binder: &CompilationBindingContext<'_>,
    implementation: ImplementationSymbolId,
) -> Result<Option<AnySymbolId>, FactQueryError> {
    let subject = binder
        .resolve_symbol_query(SymbolQueryRequest::<ImplementationSubjectQuery>::new(implementation))
        .map_err(binding_query_error)?;

    let definition = match subject.value().ty() {
        TypeExpressionTemplate::Named { definition, .. } => *definition,
        TypeExpressionTemplate::Resolved(ty) => match binder.semantic_values().type_data(*ty) {
            TypeData::Named { definition, .. } => *definition,
            _ => return Ok(None),
        },
        _ => return Ok(None),
    };

    Ok(Some(definition.into_any()))
}

fn trusted_module_of_internal(
    symbols: &SymbolGraph,
    imported: &ImportedSymbolSkeleton,
    target: AnySymbolId,
) -> Option<ModuleSymbolId> {
    let mut current = target;

    let module = loop {
        if let AnySymbolId::Module(module) = current {
            break imported.module(module)?;
        }

        current = imported.containing_symbol(current)?;
    };

    let is_open = can_access_symbol(Some(symbols), Some(imported), target, NameAccess::Local);

    (module.is_trusted() && !is_open).then(|| module.id())
}

/// Returns what a message calls an internal declaration. A constructor without a name is called like its type.
fn internal_name(
    binder: &CompilationBindingContext<'_>,
    imported: &ImportedSymbolSkeleton,
    target: AnySymbolId,
) -> Result<DiagnosticName, FactQueryError> {
    if let AnySymbolId::Module(module) = target {
        return Ok(module_name(imported, module));
    }

    if let Some(name) = imported.member_name(target) {
        return Ok(DiagnosticName::of(name));
    }

    let path = bray_checker::declaration_path(&CompilationCheckerContext::new(*binder), target)?;

    Ok(DiagnosticName::qualified(&path))
}

fn module_name(imported: &ImportedSymbolSkeleton, module: ModuleSymbolId) -> DiagnosticName {
    let module = imported.module(module).expect("the module is imported");

    let ModuleOwnerId::Package(package) = module.owner() else {
        panic!("an imported module belongs to a package: {module:?}");
    };

    let package = imported
        .package(package)
        .expect("the package of an imported module is imported");

    DiagnosticName::qualified(&bray_checker::imported_module_path(package.identity(), module.path()))
}

#[cfg(test)]
mod tests {
    use bray_diagnostics::DiagnosticKind;
    use bray_source::{SourceIdentity, SourceInput, SourceVersion};
    use bray_symbols::{PackageIdentity, ProductKind};

    use crate::fact::CancellationToken;
    use crate::test_support::compilation_with_sources_product_and_worker_budget;
    use crate::{CompilationRequest, WorkerBudget};

    const TRUSTED_LAMBDA: &str = "func main() { let check = trusted lambda() {}; _ = check; }";

    #[test]
    fn a_trusted_lambda_counts_as_a_trusted_declaration() {
        assert_eq!(
            trusted_module_errors(&[&format!("module app; {TRUSTED_LAMBDA}")], ProductKind::Library),
            [(
                DiagnosticKind::DeclarationTrustedOutsideTrustedModule,
                "trusted lambda() {}".to_owned()
            )]
        );

        assert_eq!(
            trusted_module_errors(&[&format!("trusted module app; {TRUSTED_LAMBDA}")], ProductKind::Library),
            []
        );

        // A default value is part of the surface and not of a body.
        assert_eq!(
            trusted_module_errors(
                &["module app; func run(entry: func() -> u32 = trusted lambda() -> u32 { return 1; }) {}"],
                ProductKind::Library
            )
            .len(),
            1
        );

        // Each lambda belongs to the module around it.
        assert_eq!(
            trusted_module_errors(
                &[&format!(
                    "trusted module app {{ func main() {{}} }} trusted module raw {{ {TRUSTED_LAMBDA} }}"
                )],
                ProductKind::Library
            ),
            [(
                DiagnosticKind::DeclarationTrustedModuleWithoutTrusted,
                "trusted module app { func main() {} }".to_owned()
            )]
        );
    }

    #[test]
    fn a_part_that_the_product_leaves_out_can_hold_the_trusted_code() {
        for trusted in ["trusted func check() {}", TRUSTED_LAMBDA] {
            let sources = [
                "trusted module app; func ordinary() {}",
                &format!("@test trusted module app; {trusted}"),
            ];

            for product in [ProductKind::Library, ProductKind::Test] {
                assert_eq!(trusted_module_errors(&sources, product), [], "{trusted}");
            }
        }
    }

    #[test]
    fn a_syntax_error_can_hide_trusted_code() {
        for source in [
            "trusted module app; trusted func hello( {}",
            "trusted module app; trusted hello() {}",
            "trusted module app { trusted func }",
            "trusted module app; func hello() { let check = trusted lambda( {}; }",
        ] {
            assert_eq!(trusted_module_errors(&[source], ProductKind::Library), [], "{source}");
        }

        // The broken header gives the second source another module name.
        assert_eq!(
            trusted_module_errors(
                &[
                    "trusted module app; func main() {}",
                    "trusted modul app; trusted func hello() {}"
                ],
                ProductKind::Library
            ),
            []
        );
    }

    #[test]
    fn an_edit_in_a_body_can_add_the_trusted_lambda_and_keeps_the_source_graph() {
        let source = |version, body: &str| {
            SourceInput::virtual_text(
                SourceIdentity::new(1),
                "app",
                SourceVersion::new(version),
                format!("trusted module app; func main() {{ {body} }}"),
            )
        };

        let previous = compilation(&[], ProductKind::Library).updated_sources(vec![source(0, "")]);

        assert_eq!(errors_of(&previous).len(), 1);

        let updated = previous.updated_sources(vec![source(1, "_ = trusted lambda() {};")]);

        assert_eq!(errors_of(&updated), []);

        assert!(
            previous
                .state
                .product_source_graph
                .shares_storage_with(&updated.state.product_source_graph)
        );
    }

    #[test]
    fn a_build_can_refuse_trusted_modules() {
        let source = "trusted module app; trusted func hello() {}";
        let package = PackageIdentity::try_new("example.application").expect("the package identity is valid");

        let compilation = |refused: Option<&PackageIdentity>| {
            let source = SourceInput::virtual_text(SourceIdentity::new(0), "main.bray", SourceVersion::new(0), source);
            let request = CompilationRequest::new(package.clone(), vec![source]);

            crate::Compilation::load(match refused {
                Some(package) => request.with_refused_trusted_code(package.clone()),
                None => request,
            })
        };

        assert_eq!(errors_of(&compilation(None)), []);

        assert_eq!(
            errors_of(&compilation(Some(&package))),
            [(
                DiagnosticKind::DeclarationTrustedModuleNotAccepted,
                "trusted module app;".to_owned()
            )]
        );
    }

    fn trusted_module_errors(sources: &[&str], product_kind: ProductKind) -> Vec<(DiagnosticKind, String)> {
        errors_of(&compilation(sources, product_kind))
    }

    fn errors_of(compilation: &crate::Compilation) -> Vec<(DiagnosticKind, String)> {
        compilation
            .trusted_module_diagnostics(false, &CancellationToken::new())
            .unwrap_or_else(|error| panic!("the sources must have a source graph: {error:?}"))
            .iter()
            .map(|diagnostic| {
                let span = diagnostic.primary_span().expect("the error has a place");

                let source = compilation.source(span.source_id()).expect("the error lies in a source");

                let text = source
                    .text_slice(span.resolve(source).range())
                    .expect("the error lies in the text");

                (diagnostic.kind(), text.to_owned())
            })
            .collect()
    }

    fn compilation(sources: &[&str], product_kind: ProductKind) -> crate::Compilation {
        compilation_with_sources_product_and_worker_budget(sources, product_kind, WorkerBudget::serial())
    }
}
