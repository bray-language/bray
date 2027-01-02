use std::collections::{BTreeMap, BTreeSet};

use bray_binder::{
    NameAccess, SymbolQueryProvider, access_path_tokens, can_access_symbol, using_covers_path, using_scope_contains,
};
use bray_bound_tree::BoundReferenceTarget;
use bray_declarations::{DeclarationKind, DeclarationRecord, DeclarationTable, ModulePath, SyntaxAnchor};
use bray_diagnostics::{
    Diagnostic, DiagnosticArg, DiagnosticBag, DiagnosticKind, DiagnosticLabel, DiagnosticLabelKind, DiagnosticNote,
    DiagnosticNoteKind, SeverityKind,
};
use bray_source::SourceId;
use bray_symbols::{
    AnySymbolId, ImplementationSymbolId, ModuleSurfaceQuery, ModuleSymbolId, SymbolGraph, SymbolOrigin,
    SymbolQueryRequest,
};
use bray_syntax::{
    AccessExpressionSyntax, PathSyntax, SourceUnitSyntax, SyntaxKind, SyntaxWalkControl, SyntaxWalkEvent,
    walk_source_unit,
};

use crate::compilation::Compilation;
use crate::compilation::tooling::{VisitEnd, declaration_containers};
use crate::fact::{CancellationToken, FactQueryError, QueryPriority};

/// A `using` declaration that can be unused.
struct UsingCandidate<'declarations> {
    module: ModuleSymbolId,
    declaration: &'declarations DeclarationRecord,
    target: AnySymbolId,
    /// Whether the declaration also makes internal names of its target available.
    internal_scope: bool,
    /// The implementations of other packages that the declaration brings in.
    implementations: BTreeSet<ImplementationSymbolId>,
}

impl UsingCandidate<'_> {
    /// Returns the path that the declaration makes available.
    fn path(&self) -> &ModulePath {
        self.declaration
            .name()
            .and_then(|name| name.as_path())
            .expect("validated using has a path")
    }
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

        let participation = self.participating_implementations(cancellation)?;

        let mut implementations = BTreeMap::<SyntaxAnchor, BTreeSet<ImplementationSymbolId>>::new();

        for participant in participation.value().implementations() {
            for using in participant.evidence().using_declarations() {
                implementations.entry(*using).or_default().insert(participant.implementation());
            }
        }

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
                    implementations: implementations.remove(&declaration.syntax_anchor()).unwrap_or_default(),
                });
            }
        }

        let mut used = self.used_candidates(&candidates, symbols, declarations, cancellation)?;

        add_needed_for_implementations(&candidates, &mut used);

        let mut diagnostics = DiagnosticBag::new();

        for candidate in candidates
            .iter()
            .enumerate()
            .filter(|(index, _)| !used.contains(index))
            .map(|(_, candidate)| candidate)
        {
            let span = candidate.declaration.syntax_anchor().span();
            let name = candidate.path();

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

        let syntax = self
            .source_unit_syntax(source)
            .unwrap_or_else(|| panic!("a source with a using declaration has syntax, not {source:?}"));

        let written = written_paths(
            syntax.source_unit(),
            candidates.iter().map(|(_, candidate)| candidate.path().segments()),
        );

        // A name that uses a declaration starts with the same path. Only an internal scope also serves other names. The
        // declarations that stay are almost always used, so the search below can end at the first use of the last one.
        let mut unused = candidates.to_vec();

        unused.retain(|(_, candidate)| candidate.internal_scope || written.contains(candidate.path().segments()));

        if unused.is_empty() {
            return Ok(Vec::new());
        }

        let containers = declaration_containers(declarations, source);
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
                .map(|token| token.text().to_owned())
                .collect();
        }

        let Some(path) = anchor.find_descendant::<PathSyntax>(|anchor| self.syntax(anchor)) else {
            return Vec::new();
        };

        path.identifier_tokens().map(|token| token.text().to_owned()).collect()
    }
}

/// Returns the paths among `paths` that a source writes outside of its `using` declarations, alone or in a longer path.
fn written_paths<'path>(
    source: &SourceUnitSyntax,
    paths: impl Iterator<Item = &'path [String]>,
) -> BTreeSet<&'path [String]> {
    let mut by_last_name = BTreeMap::<&str, Vec<&[String]>>::new();
    let mut shortest = usize::MAX;

    for path in paths {
        if let Some(last) = path.last() {
            by_last_name.entry(last).or_default().push(path);
            shortest = shortest.min(path.len());
        }
    }

    let mut written = BTreeSet::new();

    // The names up to the current token that only dots separate.
    let mut names = Vec::new();
    let mut is_after_dot = false;

    walk_source_unit(source, |event| {
        match event {
            SyntaxWalkEvent::EnterNode(node) if node.kind() == SyntaxKind::UsingDeclaration => {
                return SyntaxWalkControl::SkipChildren;
            }
            SyntaxWalkEvent::Token(token) if token.kind() == SyntaxKind::DotToken => is_after_dot = true,
            SyntaxWalkEvent::Token(token) => {
                if !std::mem::take(&mut is_after_dot) {
                    names.clear();
                }

                names.push(token.text());

                if names.len() < shortest {
                    return SyntaxWalkControl::Continue;
                }

                for path in by_last_name.get(token.text()).into_iter().flatten() {
                    if path.len() <= names.len() && path.iter().eq(&names[names.len() - path.len()..]) {
                        written.insert(*path);
                    }
                }
            }
            _ => {}
        }

        SyntaxWalkControl::Continue
    });

    written
}

/// Adds the positions of the candidates that no name uses, but that bring in implementations which no other `using` of
/// their module brings in. Whether the package needs an implementation isn't known here, so such a `using` counts as
/// used.
fn add_needed_for_implementations(candidates: &[UsingCandidate<'_>], used: &mut BTreeSet<usize>) {
    let mut unnamed = (0..candidates.len())
        .filter(|index| !used.contains(index) && !candidates[*index].implementations.is_empty())
        .collect::<Vec<_>>();

    // A `using` that brings in more makes a narrower one unnecessary.
    unnamed.sort_by_key(|index| std::cmp::Reverse(candidates[*index].implementations.len()));

    for index in unnamed {
        let candidate = &candidates[index];

        let is_covered = used.iter().map(|other| &candidates[*other]).any(|other| {
            other.module == candidate.module && candidate.implementations.is_subset(&other.implementations)
        });

        if !is_covered {
            used.insert(index);
        }
    }
}
