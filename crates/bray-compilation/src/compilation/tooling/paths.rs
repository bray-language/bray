use bray_declarations::{DeclarationKind, DeclarationRecord, SyntaxAnchor};
use bray_source::SourceId;
use bray_symbols::{AnySymbolId, MemberLookupResult, SymbolGraph};
use bray_syntax::{PathSyntax, SyntaxKind};

use super::lookup::{SyntaxContainers, declaration_containers};
use crate::compilation::binder::{CompilationBindingContext, binding_query_error, type_binder};
use crate::compilation::state::Compilation;
use crate::fact::{CancellationToken, FactQueryError};

/// Finds what the paths of one source name, such as those of types and traits.
pub(super) struct SourcePaths<'compilation> {
    compilation: &'compilation Compilation,
    pub(super) binder: CompilationBindingContext<'compilation>,
    pub(super) symbols: &'compilation SymbolGraph,
    declarations: SyntaxContainers<&'compilation DeclarationRecord>,
}

impl<'compilation> SourcePaths<'compilation> {
    pub(super) fn new(
        compilation: &'compilation Compilation,
        source: SourceId,
        cancellation: &'compilation CancellationToken,
    ) -> Result<Self, FactQueryError> {
        Ok(Self {
            compilation,
            binder: compilation.binding_context(cancellation)?,
            symbols: compilation.symbol_graph()?,
            declarations: declaration_containers(compilation.product_source_graph()?.declarations(), source),
        })
    }

    /// Returns the declaration in whose scope a path lies, unless the path names a module or what it makes visible.
    pub(super) fn declaration(&self, path: SyntaxAnchor) -> Option<&'compilation DeclarationRecord> {
        self.declarations
            .innermost(path)
            .copied()
            .filter(|declaration| !matches!(declaration.kind(), DeclarationKind::Module | DeclarationKind::Using))
    }

    /// Returns what a path in the scope of a declaration names.
    pub(super) fn target(
        &self,
        declaration: &DeclarationRecord,
        path: &PathSyntax,
    ) -> Result<Option<AnySymbolId>, FactQueryError> {
        let owner = match self.symbols.symbol_for_declaration(declaration.id()) {
            Some(owner) => owner,
            None => self
                .compilation
                .source_module_for_declaration(self.symbols, declaration)?
                .id()
                .into(),
        };

        let binding = type_binder(&self.binder, owner)
            .and_then(|binder| binder.bind_surface_path(path))
            .map_err(binding_query_error)?;

        Ok(match binding {
            MemberLookupResult::Found(target) => Some(target),
            _ => None,
        })
    }

    /// Returns what the path at `syntax` names, or nothing when other syntax is there.
    pub(super) fn target_at(&self, syntax: SyntaxAnchor) -> Result<Option<AnySymbolId>, FactQueryError> {
        if syntax.syntax_kind() != SyntaxKind::Path || syntax.is_recovered() {
            return Ok(None);
        }

        let Some(declaration) = self.declaration(syntax) else {
            return Ok(None);
        };

        let path = syntax
            .find_node(|anchor| self.compilation.syntax(anchor))
            .and_then(|node| node.cast::<PathSyntax>())
            .expect("the anchor of a path retains its syntax");

        self.target(declaration, &path)
    }
}
