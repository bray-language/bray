use bray_source::SourceSnapshot;
use bray_symbols::{AnySymbolId, MemberLookupResult};
use bray_syntax::SyntaxToken;

use super::super::binding::NameLookupResult;
use super::super::category::ResolvedName;
use super::super::diagnostic::NameReference;
use super::core::{NameAccess, PathBindingContext, visible_imported_path_root};
use super::prefix::{
    PathLookup, imported_path_prefix, is_compiler_known_module, next_compiler_known_prefix, next_module_prefix,
    token_reference,
};
use crate::{BindingQueryContext, BindingQueryResult, binder::Binder};

impl<C> Binder<'_, C>
where
    C: BindingQueryContext + ?Sized,
{
    /// Returns whether a path has to look for a module, after the lookup of its first name alone.
    ///
    /// A module that the compiler provides can have the name of a package, whose modules then belong to the same path.
    pub(crate) fn starts_module_route(&self, first: &NameLookupResult<ResolvedName>) -> bool {
        matches!(first, MemberLookupResult::NotFound)
            || is_compiler_known_module(self.binding_context().symbols(), first)
    }

    pub(crate) fn lookup_module_route(
        &self,
        context: PathBindingContext,
        source: &SourceSnapshot,
        tokens: impl IntoIterator<Item = SyntaxToken>,
    ) -> BindingQueryResult<Option<(PathLookup, usize, NameAccess)>, C::UpstreamError> {
        let references = tokens
            .into_iter()
            .map(|token| token_reference(source, token))
            .collect::<Option<Vec<_>>>();

        let Some(references) = references else {
            return Ok(None);
        };

        let symbols = self.binding_context().symbols();
        let as_route = |(_, length, lookup)| (lookup, length, context.access());

        let local =
            next_module_prefix(symbols, context.module_owner(), None, &references, context.access()).map(as_route);

        let components = references.iter().map(NameReference::text).collect::<Vec<_>>();

        let imported = match context.module() {
            Some(module) => visible_imported_path_root(self.binding_context(), module, &components)?,
            None => None,
        }
        .and_then(|root| {
            let access = root.name_access(context.access());

            let (lookup, length) = imported_path_prefix(root, &references, access);

            match &lookup {
                MemberLookupResult::Found(ResolvedName::Surface(AnySymbolId::Module(_)))
                | MemberLookupResult::Inaccessible(_)
                | MemberLookupResult::Malformed(_)
                | MemberLookupResult::Ambiguous(_)
                | MemberLookupResult::WrongKind(_)
                | MemberLookupResult::UndeclaredDependency => Some((lookup, length, access)),
                MemberLookupResult::Found(_) | MemberLookupResult::NotFound => None,
            }
        });

        let selected = match (local, imported) {
            (Some(local), Some(imported)) => {
                let local_priority = (matches!(local.0, MemberLookupResult::Found(_)), local.1);

                let imported_priority = (matches!(imported.0, MemberLookupResult::Found(_)), imported.1);

                Some(if imported_priority > local_priority {
                    imported
                } else {
                    local
                })
            }
            (Some(local), None) => Some(local),
            (None, Some(imported)) => Some(imported),
            // The modules that the compiler provides continue those of the package with the same name.
            (None, None) => next_compiler_known_prefix(symbols, None, &references, context.access()).map(as_route),
        };

        Ok(selected.map(|(result, length, access)| {
            let reference_index = length.saturating_sub(1).min(references.len().saturating_sub(1));

            let reference = references.into_iter().nth(reference_index);

            (PathLookup { result, reference }, length, access)
        }))
    }
}
