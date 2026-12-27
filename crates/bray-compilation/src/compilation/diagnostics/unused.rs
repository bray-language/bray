use std::collections::{BTreeMap, BTreeSet};

use bray_binder::{
    NameAccess, SymbolQueryProvider, access_path_tokens, can_access_symbol, using_covers_path, using_scope_contains,
};
use bray_bound_tree::BoundReferenceTarget;
use bray_declarations::{DeclarationKind, DeclarationRecord, DeclarationTable, SyntaxAnchor};
use bray_diagnostics::{
    Diagnostic, DiagnosticArg, DiagnosticBag, DiagnosticKind, DiagnosticLabel, DiagnosticLabelKind, DiagnosticNote,
    DiagnosticNoteKind, SeverityKind,
};
use bray_source::SourceId;
use bray_symbols::{
    AnySymbolId, ImplementationCoherenceDomainKey, ModuleSurfaceQuery, ModuleSymbolId, SymbolGraph, SymbolOrigin,
    SymbolQueryRequest,
};
use bray_syntax::{AccessExpressionSyntax, PathSyntax, SourceSyntaxNode, SyntaxKind};

use crate::compilation::Compilation;
use crate::compilation::tooling::{VisitEnd, declaration_containers};
use crate::fact::{CancellationToken, FactQueryError, QueryPriority};

/// A `using` declaration that only names can use.
struct UsingCandidate<'declarations> {
    module: ModuleSymbolId,
    declaration: &'declarations DeclarationRecord,
    target: AnySymbolId,
    /// Whether the declaration also makes internal names of its target available.
    internal_scope: bool,
}

impl Compilation {
    pub(super) fn unused_using_diagnostics(
        &self,
        cancellation: &CancellationToken,
    ) -> Result<DiagnosticBag, FactQueryError> {
        let declarations = self.product_source_graph()?.declarations();

        if !declarations
            .declarations()
            .iter()
            .any(|declaration| declaration.kind() == DeclarationKind::Using)
        {
            return Ok(DiagnosticBag::new());
        }

        let symbols = self.symbol_graph()?;
        let binder = self.binding_context(cancellation)?;

        // Participation retains this Arc-backed package identity and its exact source evidence.
        let domain = ImplementationCoherenceDomainKey::new(self.package_identity().clone());

        let participation = self.implementation_participation_with_cancellation(domain, cancellation)?;

        let activating_usings = participation
            .value()
            .implementations()
            .iter()
            .flat_map(|implementation| implementation.evidence().using_declarations().iter().copied())
            .collect::<BTreeSet<_>>();

        let mut candidates = Vec::new();

        for module in symbols
            .modules()
            .iter()
            .filter(|module| module.origin() == SymbolOrigin::Source)
        {
            cancellation.check()?;

            let surface = binder
                .resolve_symbol_query(SymbolQueryRequest::<ModuleSurfaceQuery>::new(module.id()))
                .map_err(crate::compilation::binder::binding_query_error)?;

            for using in surface.value().usings() {
                let declaration = declarations
                    .declaration(using.declaration())
                    .expect("validated using has a declaration");

                if activating_usings.contains(&declaration.syntax_anchor()) {
                    continue;
                }

                let internal_scope = using.permits_internal_access()
                    && !matches!(using.target(), AnySymbolId::Package(_))
                    && symbols
                        .symbol_origin(using.target())
                        .is_none_or(|origin| origin == SymbolOrigin::Imported);

                candidates.push(UsingCandidate {
                    module: module.id(),
                    declaration,
                    target: using.target(),
                    internal_scope,
                });
            }
        }

        let used = self.used_candidates(&candidates, symbols, declarations, cancellation)?;
        let mut diagnostics = DiagnosticBag::new();

        for UsingCandidate { declaration, .. } in candidates
            .iter()
            .enumerate()
            .filter(|(index, _)| !used.contains(index))
            .map(|(_, candidate)| candidate)
        {
            let span = declaration.syntax_anchor().span();

            let name = declaration
                .name()
                .and_then(|name| name.as_path())
                .expect("validated using has a path");

            diagnostics.add(
                Diagnostic::new(DiagnosticKind::BindingUnusedUsing, SeverityKind::Warning)
                    .with_primary_span(span)
                    .with_arg(DiagnosticArg::referenced_name(bray_diagnostics::DiagnosticName::of(name)))
                    .with_label(DiagnosticLabel::primary(DiagnosticLabelKind::NameReference, span))
                    .with_note(DiagnosticNote::new(DiagnosticNoteKind::RemoveUnusedUsing)),
            );
        }

        Ok(diagnostics)
    }

    /// Returns the positions of the candidates that a reference uses.
    fn used_candidates(
        &self,
        candidates: &[UsingCandidate<'_>],
        symbols: &SymbolGraph,
        declarations: &DeclarationTable,
        cancellation: &CancellationToken,
    ) -> Result<BTreeSet<usize>, FactQueryError> {
        let mut by_source = BTreeMap::<SourceId, Vec<(usize, &UsingCandidate<'_>)>>::new();

        for (index, candidate) in candidates.iter().enumerate() {
            let module = symbols
                .module(candidate.module)
                .expect("candidate belongs to a module of the graph");

            let sources = module
                .module_parts()
                .iter()
                .map(|part| declarations.module_part(*part).expect("module part is declared").source_id())
                .collect::<BTreeSet<_>>();

            for source in sources {
                by_source.entry(source).or_default().push((index, candidate));
            }
        }

        let sources = by_source.into_iter().collect::<Vec<_>>();

        let used = self.check_each(&sources, cancellation, |(source, candidates)| {
            self.used_candidates_in(*source, candidates, symbols, declarations, cancellation)
        })?;

        Ok(used.into_iter().flatten().collect())
    }

    /// Returns the positions of the candidates that a reference in one source uses.
    fn used_candidates_in(
        &self,
        source: SourceId,
        candidates: &[(usize, &UsingCandidate<'_>)],
        symbols: &SymbolGraph,
        declarations: &DeclarationTable,
        cancellation: &CancellationToken,
    ) -> Result<Vec<usize>, FactQueryError> {
        let binder = self.binding_context(cancellation)?;

        let imported = if candidates.iter().any(|(_, candidate)| candidate.internal_scope) {
            binder
                .imported_symbols()
                .map_err(crate::compilation::binder::binding_query_error)?
        } else {
            None
        };

        let containers = declaration_containers(declarations, source);
        let mut unused = candidates.to_vec();
        let mut used = Vec::new();

        self.visit_references(source, cancellation, QueryPriority::Background, &mut |target, syntax| {
            let BoundReferenceTarget::Surface(target) = target else {
                return Ok(());
            };

            let names_scope = matches!(target, AnySymbolId::Module(_) | AnySymbolId::Package(_));

            let can_use =
                |candidate: &UsingCandidate<'_>| candidate.internal_scope || names_scope || candidate.target == target;

            if !unused.iter().any(|(_, candidate)| can_use(candidate)) {
                return Ok(());
            }

            let syntax = syntax();

            let Some(declaration) = containers.innermost(syntax) else {
                return Ok(());
            };

            if matches!(declaration.kind(), DeclarationKind::Using | DeclarationKind::Module)
                || syntax == declaration.syntax_anchor()
            {
                return Ok(());
            }

            let module = self.source_module_for_declaration(symbols, declaration)?.id();
            let path = self.reference_path(syntax);
            let components = path.iter().map(String::as_str).collect::<Vec<_>>();

            unused.retain(|(index, candidate)| {
                let uses_scope = || {
                    candidate.internal_scope
                        && !can_access_symbol(Some(symbols), imported, target, NameAccess::Local)
                        && using_scope_contains(symbols, imported, candidate.target, target)
                };

                let uses_path = || {
                    (names_scope || candidate.target == target) && using_covers_path(candidate.declaration, &components)
                };

                let is_used = candidate.module == module && (uses_scope() || uses_path());

                if is_used {
                    used.push(*index);
                }

                !is_used
            });

            if unused.is_empty() {
                return Err(VisitEnd::Complete);
            }

            Ok(())
        })?;

        Ok(used)
    }

    fn reference_path(&self, anchor: SyntaxAnchor) -> Vec<String> {
        if anchor.syntax_kind() == SyntaxKind::AccessExpression {
            let Some(access) = anchor.find_descendant::<AccessExpressionSyntax>(|anchor| self.syntax(anchor)) else {
                return Vec::new();
            };

            return access_path_tokens(&access)
                .iter()
                .filter_map(|token| token.text(access.source().text()).map(str::to_owned))
                .collect();
        }

        let Some(path) = anchor.find_descendant::<PathSyntax>(|anchor| self.syntax(anchor)) else {
            return Vec::new();
        };

        path.identifier_tokens()
            .filter_map(|token| token.text(path.source().text()).map(str::to_owned))
            .collect()
    }
}
