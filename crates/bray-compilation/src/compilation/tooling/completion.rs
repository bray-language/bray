use std::collections::{BTreeMap, BTreeSet};

use bray_bound_tree::{BoundBlockItem, BoundExpression, BoundReferenceTarget, BoundUnit};
use bray_declarations::SyntaxAnchor;
use bray_source::{SourceId, SourceSnapshot, SourceSpan, TextSize};
use bray_symbols::{
    AnyLocalSymbolId, AnySymbolId, LocalBindingSymbolId, LocalScopeBoundary, LocalScopeId, LocalSymbolKey,
    LocalSymbolSnapshot, ModuleSymbolId, NameAccess, SymbolKind, SymbolName, SymbolOrigin, TypeId,
};
use bray_syntax::{
    PathSyntax, SourceSyntaxNode, SyntaxKind, SyntaxWalkControl, SyntaxWalkEvent, UsingDeclarationSyntax,
    walk_direct_child_nodes, walk_syntax_node,
};

use super::lookup::declaration_for_syntax;
use super::position::{CompletionPosition, PositionSyntax};
use crate::compilation::binder::{binding_query_error, using_path_candidates};
use crate::compilation::state::Compilation;
use crate::fact::{CancellationToken, FactQueryError, QueryPriority};

/// One ordinary name visible to completion lookup at a source position.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CompletionCandidate {
    name: String,
    kind: SymbolKind,
    symbol: Option<AnySymbolId>,
    distance: usize,
}

impl CompletionCandidate {
    /// Creates a candidate for a name that no symbol identity backs, such as a parameter name of a callable type.
    pub(super) fn new(name: impl Into<String>, kind: SymbolKind) -> Self {
        Self { name: name.into(), kind, symbol: None, distance: 0 }
    }

    /// Creates a candidate for one exact symbol, `distance` scopes out from the position.
    pub(super) fn for_symbol(name: impl Into<String>, symbol: AnySymbolId, distance: usize) -> Self {
        Self {
            name: name.into(),
            kind: symbol.kind(),
            symbol: Some(symbol),
            distance,
        }
    }

    /// Returns the symbol the name selects, when one symbol backs it.
    pub const fn symbol(&self) -> Option<AnySymbolId> {
        self.symbol
    }

    /// Returns how many enclosing declarations lie between the position and the scope that declares the name.
    ///
    /// A member of the innermost enclosing declaration has distance 0. A receiver's members and other names that do
    /// not come from an enclosing scope also have distance 0.
    pub const fn distance(&self) -> usize {
        self.distance
    }

    /// Returns the visible ordinary name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Returns the semantic category of the visible symbol.
    pub const fn kind(&self) -> SymbolKind {
        self.kind
    }
}

impl Compilation {
    /// Returns declaration-backed names visible from one source position.
    pub fn completion_candidates_at(
        &self,
        source_id: SourceId,
        position: TextSize,
        cancellation: &CancellationToken,
        priority: QueryPriority,
    ) -> Result<Vec<CompletionCandidate>, FactQueryError> {
        self.run_semantic_query(cancellation, priority, || {
            // The symbol graph knows only the declarations of the product's selected modules.
            let declarations = self.product_source_graph()?.declarations();

            let declaration = self
                .syntax_at(source_id, position, cancellation, priority)?
                .and_then(|syntax| declaration_for_syntax(declarations, syntax));

            let graph = self.symbol_graph()?;
            let innermost = declaration.and_then(|declaration| graph.symbol_for_declaration(declaration.id()));

            let owners =
                std::iter::successors(innermost, |symbol| graph.containing_symbol(*symbol)).collect::<Vec<_>>();

            let mut candidates = BTreeMap::<String, (AnySymbolId, usize)>::new();

            for symbol in graph.symbols() {
                cancellation.check()?;

                let origin = graph.symbol_origin(symbol);

                let owner_distance = graph
                    .containing_symbol(symbol)
                    .and_then(|owner| owners.iter().position(|candidate| *candidate == owner))
                    .filter(|_| is_accessible_completion_symbol(graph, symbol, origin));

                let is_global_module = matches!(symbol, AnySymbolId::Module(_))
                    && matches!(origin, Some(SymbolOrigin::Imported | SymbolOrigin::CompilerKnown))
                    && graph.symbol_visibility(symbol).is_none_or(|visibility| visibility.is_public());

                // The compiler-known environment declares names that every module sees, such as `i32`.
                let environment = AnySymbolId::from(graph.compiler_known_environment().id());

                let is_ambient = graph.containing_symbol(symbol) == Some(environment)
                    && graph.symbol_visibility(symbol).is_none_or(|visibility| visibility.is_public());

                let outermost = (is_global_module || is_ambient).then_some(owners.len());

                let Some(distance) = owner_distance.or(outermost) else {
                    continue;
                };

                let Some(name) = graph.member_name(symbol) else {
                    continue;
                };

                // The nearest declaration of a name shadows those further out.
                let entry = candidates.entry(name.as_str().to_owned()).or_insert((symbol, distance));

                if distance < entry.1 {
                    *entry = (symbol, distance);
                }
            }

            Ok(candidates
                .into_iter()
                .map(|(name, (symbol, distance))| CompletionCandidate::for_symbol(name, symbol, distance))
                .collect())
        })
    }
}

impl Compilation {
    /// Returns the local names visible at a source position, each with its symbol and with its distance in scopes.
    pub fn local_completion_candidates_at(
        &self,
        source_id: SourceId,
        position: TextSize,
        cancellation: &CancellationToken,
        priority: QueryPriority,
    ) -> Result<Vec<(CompletionCandidate, AnyLocalSymbolId)>, FactQueryError> {
        let (Some(source), Some(unit)) = (
            self.source(source_id),
            self.bound_unit_at(source_id, position, cancellation, priority)?,
        ) else {
            return Ok(Vec::new());
        };

        let locals = unit.value().local_symbols();
        let visible_scopes = visible_local_scopes(source, locals, position);
        let distance = |scope| visible_scopes.iter().position(|visible| *visible == scope);

        let declared_before = |key: &LocalSymbolKey| {
            key.anchors()
                .first()
                .is_some_and(|anchor| anchor.full_text_range(source).start() <= position)
        };

        // A binding is not visible in its own initializer, which the position may still be in.
        let tree = unit.value().tree();

        let initializing = tree
            .blocks()
            .flat_map(|(_, block)| block.items())
            .filter_map(|item| match item {
                BoundBlockItem::LocalBinding(binding) => Some(binding),
                BoundBlockItem::LocalConstant(_) | BoundBlockItem::Expression(_) => None,
            })
            .filter(|binding| {
                tree.expression(binding.initializer()).is_some_and(|initializer| {
                    let range = initializer.origin().source_anchor().text_range(source);

                    range.start() <= position && position <= range.end()
                })
            })
            .flat_map(|binding| binding.bindings().iter().copied())
            .collect::<BTreeSet<_>>();

        let bindings = locals
            .bindings()
            .iter()
            .filter(|binding| declared_before(binding.key()) && !initializing.contains(&binding.id()))
            .map(|binding| {
                let symbol = AnyLocalSymbolId::from(binding.id());

                (binding.name(), SymbolKind::LocalBinding, binding.scope(), symbol)
            });

        let constants = locals
            .constants()
            .iter()
            .filter(|constant| declared_before(constant.key()))
            .map(|constant| {
                let symbol = AnyLocalSymbolId::from(constant.id());

                (constant.name(), SymbolKind::LocalConstant, constant.scope(), symbol)
            });

        let parameters = locals.anonymous_parameters().iter().map(|parameter| {
            let symbol = AnyLocalSymbolId::from(parameter.id());

            (
                parameter.name(),
                SymbolKind::AnonymousCallableParameter,
                parameter.scope(),
                symbol,
            )
        });

        Ok(bindings
            .chain(constants)
            .chain(parameters)
            .filter_map(|(name, kind, scope, symbol)| {
                let mut candidate = CompletionCandidate::new(name.as_str(), kind);

                candidate.distance = distance(scope)?;

                Some((candidate, symbol))
            })
            .collect())
    }

    /// Returns the checked type of each local binding in the bound unit at a source position.
    ///
    /// A binding whose type was recovered from an error is left out.
    pub fn local_binding_types_at(
        &self,
        source_id: SourceId,
        position: TextSize,
        cancellation: &CancellationToken,
        priority: QueryPriority,
    ) -> Result<Vec<(LocalBindingSymbolId, TypeId)>, FactQueryError> {
        let Some(source) = self.syntax_at(source_id, position, cancellation, priority)? else {
            return Ok(Vec::new());
        };

        self.run_semantic_query(cancellation, priority, || {
            let Some((key, _)) = self.bound_unit_for_syntax(source, cancellation)? else {
                return Ok(Vec::new());
            };

            let patterns = self.patterns_with_cancellation(key, cancellation)?;

            Ok(patterns
                .value()
                .binding_types()
                .iter()
                .filter(|entry| !entry.is_recovered())
                .map(|entry| (entry.binding(), entry.ty()))
                .collect())
        })
    }
}

impl Compilation {
    /// Returns the members that can complete the name after the `.` of a member access on a value.
    ///
    /// Returns `None` when the position is not in the member name of such an access, so the names visible in the
    /// enclosing scopes apply instead. The answer comes from the receiver alone and does not visit other symbols.
    pub fn member_completion_candidates_at(
        &self,
        source_id: SourceId,
        position: TextSize,
        cancellation: &CancellationToken,
        priority: QueryPriority,
    ) -> Result<Option<Vec<CompletionCandidate>>, FactQueryError> {
        self.run_semantic_query(cancellation, priority, || {
            if let Some(path) = self.module_path_syntax_at(source_id, position) {
                let is_type = matches!(self.position_syntax_at(source_id, position), PositionSyntax::Type);
                let candidates = self.module_path_completion(path, cancellation)?;

                return Ok(candidates.map(|mut candidates| {
                    candidates.retain(|candidate| !is_type || CompletionPosition::Type.accepts(candidate.kind()));

                    candidates
                }));
            }

            let Some(access) = self.member_access_syntax_at(source_id, position) else {
                return Ok(None);
            };

            let Some((key, bound)) = self.bound_unit_for_syntax(access.operation, cancellation)? else {
                return Ok(None);
            };

            let expression = bound.value().tree().expressions().find_map(|(id, expression)| {
                let anchor = expression.origin().source_anchor();

                (matches!(expression, BoundExpression::MemberAccess(_))
                    && anchor.syntax_kind() == access.operation.syntax_kind()
                    && anchor.full_range() == access.operation.full_range())
                .then_some(id)
            });

            let members: Vec<(SymbolName, AnySymbolId)> = if let Some(expression) = expression {
                let binding_context = self.binding_context_for(&key, cancellation)?;
                let semantics = self.expression_semantics_with_cancellation(key, cancellation)?;

                self.member_access_candidates(&binding_context, bound.value(), expression, semantics.value())?
            } else if access.module_path
                && let Some((module, name_access)) = module_path_receiver(bound.value(), &access)
            {
                let binding_context = self.binding_context_for(&key, cancellation)?;
                let span = SourceSpan::new(source_id, access.operation.range());

                bray_binder::member_name_candidates(&binding_context, module.into(), span, name_access)
                    .map_err(binding_query_error)?
                    .into_iter()
                    .collect()
            } else {
                return Ok(None);
            };

            Ok(Some(
                members
                    .into_iter()
                    .map(|(name, member)| CompletionCandidate::for_symbol(name.as_str(), member, 0))
                    .collect(),
            ))
        })
    }

    /// Lists the names that can follow the module path before the cursor in a `using` declaration or in another path.
    /// Returns `None` when the path before the cursor of another path doesn't lead to a module.
    fn module_path_completion(
        &self,
        path: ModulePathSyntax,
        cancellation: &CancellationToken,
    ) -> Result<Option<Vec<CompletionCandidate>>, FactQueryError> {
        let nothing = path.belongs_to_using.then(Vec::new);

        // A module that the product does not select has no symbols.
        let Some(module) = self.module_around(path.syntax)? else {
            return Ok(nothing);
        };

        let binding_context = self.binding_context(cancellation)?;

        let candidates = using_path_candidates(&binding_context, module, &path.prefix, path.span, path.access)
            .map_err(binding_query_error)?;

        if candidates.is_empty() {
            return Ok(nothing);
        }

        Ok(Some(
            candidates
                .into_iter()
                .map(|(name, member)| CompletionCandidate::for_symbol(name.as_str(), member, 0))
                .collect(),
        ))
    }

    /// Returns the module whose declarations contain `syntax`.
    pub(in crate::compilation) fn module_around(
        &self,
        syntax: SyntaxAnchor,
    ) -> Result<Option<ModuleSymbolId>, FactQueryError> {
        let declarations = self.product_source_graph()?.declarations();
        let graph = self.symbol_graph()?;

        let Some(declaration) = declaration_for_syntax(declarations, syntax) else {
            return Ok(None);
        };

        // A `using` or `export` declaration has no symbol.
        let part = declarations.module_parts().iter().find(|part| {
            declarations
                .link_declarations(part.id())
                .is_some_and(|links| links.contains(&declaration.id()))
        });

        if let Some(part) = part {
            return Ok(graph.module_for_part(part.id()).map(|module| module.id()));
        }

        let innermost = graph.symbol_for_declaration(declaration.id());

        let module =
            std::iter::successors(innermost, |symbol| graph.containing_symbol(*symbol)).find_map(
                |symbol| match symbol {
                    AnySymbolId::Module(module) => Some(module),
                    _ => None,
                },
            );

        Ok(module)
    }

    /// Returns the path before the segment at a source position in a `using` declaration or in another path, when a `.`
    /// precedes that segment.
    fn module_path_syntax_at(&self, source_id: SourceId, position: TextSize) -> Option<ModulePathSyntax> {
        let syntax = self.source_unit_syntax(source_id)?;
        let mut found = None;

        walk_syntax_node(syntax.source_unit(), |event| {
            let SyntaxWalkEvent::EnterNode(node) = event else {
                return SyntaxWalkControl::Continue;
            };

            let full_range = node.full_range();

            if position < full_range.start() || full_range.end() < position {
                return SyntaxWalkControl::SkipChildren;
            }

            let (path, belongs_to_using, access) = if let Some(using) = node.cast::<UsingDeclarationSyntax>() {
                let access = match using.internal_keyword() {
                    Some(_) => NameAccess::Internal,
                    None => NameAccess::Public,
                };

                (using.path(), true, access)
            } else if let Some(path) = node.cast::<PathSyntax>() {
                (path, false, NameAccess::Local)
            } else {
                return SyntaxWalkControl::Continue;
            };

            let mut prefix = Vec::new();
            let mut follows_dot = false;

            for token in path.tokens().filter(|token| !token.is_missing()) {
                let range = token.range();

                // The identifier that reaches the cursor is the segment being completed.
                if position <= range.end() && token.kind() == SyntaxKind::IdentifierToken || position <= range.start() {
                    break;
                }

                match token.kind() {
                    SyntaxKind::DotToken => follows_dot = true,
                    SyntaxKind::IdentifierToken => {
                        let Some(name) = SymbolName::try_new(token.shared_text()) else {
                            return SyntaxWalkControl::Stop;
                        };

                        prefix.push(name);
                        follows_dot = false;
                    }
                    _ => return SyntaxWalkControl::Stop,
                }
            }

            if follows_dot && !prefix.is_empty() {
                found = Some(ModulePathSyntax {
                    syntax: SyntaxAnchor::from_node(&node),
                    belongs_to_using,
                    prefix,
                    span: path.source().span(path.range()),
                    access,
                });
            }

            SyntaxWalkControl::Stop
        });

        found
    }

    /// Returns the innermost member access whose member name, after its `.`, contains a source position.
    fn member_access_syntax_at(&self, source_id: SourceId, position: TextSize) -> Option<MemberAccessSyntax> {
        let syntax = self.source_unit_syntax(source_id)?;
        let mut access = None;

        walk_syntax_node(syntax.source_unit(), |event| {
            let SyntaxWalkEvent::EnterNode(node) = event else {
                return SyntaxWalkControl::Continue;
            };

            let full_range = node.full_range();

            if position < full_range.start() || full_range.end() < position {
                return SyntaxWalkControl::SkipChildren;
            }

            // Only member accesses can precede the operation when its receiver is a module path.
            let mut module_path = node.kind() == SyntaxKind::AccessExpression;

            walk_direct_child_nodes(&node, |operation| {
                let range = operation.range();

                if operation.kind() == SyntaxKind::MemberAccessOperation
                    && range.start() < position
                    && position <= range.end()
                {
                    access = Some(MemberAccessSyntax {
                        expression: SyntaxAnchor::from_node(&node),
                        operation: SyntaxAnchor::from_node(&operation),
                        module_path,
                    });

                    return SyntaxWalkControl::Stop;
                }

                module_path &= operation.kind() == SyntaxKind::MemberAccessOperation;

                SyntaxWalkControl::Continue
            });

            SyntaxWalkControl::Continue
        });

        access
    }
}

/// The module path before a completion position in a `using` declaration or in another path, such as that of a type.
struct ModulePathSyntax {
    syntax: SyntaxAnchor,
    belongs_to_using: bool,
    prefix: Vec<SymbolName>,
    span: SourceSpan,
    /// The access that the path uses when it is bound.
    access: NameAccess,
}

/// A member access operation at a completion position, with the expression it belongs to.
struct MemberAccessSyntax {
    expression: SyntaxAnchor,
    operation: SyntaxAnchor,
    /// Whether only member accesses precede the operation in an access expression.
    module_path: bool,
}

/// Returns the module that the dotted path before `access` names, and the access its members use.
///
/// The binder binds a module path as a name for the module, anchored at the access expression or at
/// the member access that names it. The receiver is the last such name before the operation.
fn module_path_receiver(unit: &BoundUnit, access: &MemberAccessSyntax) -> Option<(ModuleSymbolId, NameAccess)> {
    let expression = access.expression.full_range();
    let operation = access.operation.full_range();

    unit.tree()
        .expressions()
        .filter_map(|(_, bound)| {
            let BoundExpression::Name(name) = bound else {
                return None;
            };

            let BoundReferenceTarget::Surface(AnySymbolId::Module(module)) = name.target() else {
                return None;
            };

            let anchor = bound.origin().source_anchor();

            let names_path = (anchor.syntax_kind() == access.expression.syntax_kind()
                && anchor.full_range() == expression)
                || (anchor.syntax_kind() == SyntaxKind::MemberAccessOperation
                    && expression.contains_range(anchor.full_range())
                    && anchor.full_range().end() <= operation.start());

            names_path.then_some((module, name.name_access()))
        })
        .last()
}

/// Returns the local scopes visible at `position`, innermost first.
fn visible_local_scopes(
    source: &SourceSnapshot,
    locals: &LocalSymbolSnapshot,
    position: TextSize,
) -> Vec<LocalScopeId> {
    let innermost = locals
        .scopes()
        .iter()
        .filter(|scope| {
            let anchor = scope.syntax_anchor();
            let range = anchor.full_text_range(source);

            // A block starts after its opening brace.
            let started = match scope.boundary() {
                LocalScopeBoundary::Block => anchor.text_range(source).start() < position,
                LocalScopeBoundary::Root
                | LocalScopeBoundary::Callable
                | LocalScopeBoundary::PatternArm
                | LocalScopeBoundary::Contract => range.start() <= position,
            };

            started && position <= range.end()
        })
        .min_by_key(|scope| scope.syntax_anchor().full_text_range(source).len());

    std::iter::successors(innermost, |scope| scope.parent().and_then(|parent| locals.scope(parent)))
        .map(|scope| scope.id())
        .collect()
}

fn is_accessible_completion_symbol(
    graph: &bray_symbols::SymbolGraph,
    symbol: AnySymbolId,
    origin: Option<SymbolOrigin>,
) -> bool {
    matches!(origin, Some(SymbolOrigin::Source))
        || graph.symbol_visibility(symbol).is_none_or(|visibility| visibility.is_public())
}
