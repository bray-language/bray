//! Help for names that nothing has.

use std::collections::BTreeMap;

use bray_declarations::DeclarationKind;
use bray_diagnostics::{
    Diagnostic, DiagnosticArg, DiagnosticBag, DiagnosticKind, DiagnosticName, DiagnosticNote, DiagnosticNoteKind,
};
use bray_source::{SourceSpan, TextRange, TextSize};
use bray_symbols::{AnySymbolId, MemberLookupResult, NameAccess, SymbolKind, SymbolName, UnionSymbolId};
use bray_syntax::SyntaxKind;

use crate::compilation::Compilation;
use crate::compilation::binder::{binding_query_error, using_path_candidates};
use crate::compilation::tooling::CompletionPosition;
use crate::fact::{CancellationToken, FactQueryError, QueryPriority};

impl Compilation {
    /// Adds what the program may have meant to each error about a name that isn't found.
    pub(in crate::compilation) fn explain_unresolved_names(
        &self,
        diagnostics: DiagnosticBag,
        cancellation: &CancellationToken,
    ) -> Result<DiagnosticBag, FactQueryError> {
        if diagnostics.by_kind(DiagnosticKind::BindingUnresolvedName).next().is_none() {
            return Ok(diagnostics);
        }

        diagnostics
            .into_iter()
            .map(|diagnostic| {
                let note = match (diagnostic.kind(), diagnostic.primary_span()) {
                    (DiagnosticKind::BindingUnresolvedName, Some(span)) => self.meant_name(span, cancellation)?,
                    _ => None,
                };

                Ok(match note {
                    Some(note) => diagnostic.with_note(note),
                    None => diagnostic,
                })
            })
            .collect::<Result<Vec<Diagnostic>, FactQueryError>>()
            .map(DiagnosticBag::from)
    }

    /// Returns a note about the name that the program may have meant with the one at the end of `span`.
    fn meant_name(
        &self,
        span: SourceSpan,
        cancellation: &CancellationToken,
    ) -> Result<Option<DiagnosticNote>, FactQueryError> {
        let source = self.source(span.source_id()).expect("a diagnostic belongs to a source");
        let range = span.resolve(source).range();
        let text = source.text_slice(range).expect("a span covers text of its source");

        let name = text
            .rsplit(|character: char| !character.is_alphanumeric() && character != '_')
            .next()
            .and_then(SymbolName::try_new);

        let Some(name) = name else {
            return Ok(None);
        };

        let is_assigned_by_statement = is_assigned_by_statement(source.text(), range);

        let (source, position, priority) = (span.source_id(), range.end(), QueryPriority::Interactive);

        let members = self.member_completion_candidates_at(source, position, cancellation, priority)?;

        let is_member = members.is_some();

        // Each name with the text that selects it from here. The other names can stand here by themselves.
        let mut selectable = BTreeMap::new();

        // Each union that can stand here, with the text that selects it.
        let mut unions = Vec::new();

        match members {
            Some(members) => {
                for member in members {
                    selectable.insert(member.name().to_owned(), None);
                }
            }
            None => {
                let place = self.completion_position_at(source, position, cancellation, priority)?;

                // Completion offers only keywords where a declaration starts, also when its header has a name. The name
                // of an implementation selects nothing in a body. Only storage can be assigned.
                let fits = |kind: SymbolKind| {
                    (matches!(place, CompletionPosition::Keywords(_)) || place.accepts(kind))
                        && !kind.is_implementation()
                        && (!is_assigned_by_statement
                            || kind.is_local()
                            || matches!(kind, SymbolKind::Static | SymbolKind::CallableParameter))
                };

                self.add_names_through_usings(&mut selectable, &mut unions, span, &fits, cancellation)?;

                let locals = self.local_completion_candidates_at(source, position, cancellation, priority)?;

                let visible = self
                    .completion_candidates_at(source, position, cancellation, priority)?
                    .into_iter()
                    .chain(locals.into_iter().map(|(local, _)| local));

                for candidate in visible.filter(|candidate| fits(candidate.kind())) {
                    if let (Some(AnySymbolId::Union(union)), Some(name)) =
                        (candidate.symbol(), SymbolName::try_new(candidate.name()))
                    {
                        unions.push((DiagnosticName::of(&name), union));
                    }

                    selectable.insert(candidate.name().to_owned(), None);
                }
            }
        }

        if let Some(Some(path)) = selectable.get(name.as_str()) {
            // The note owns its text.
            let path = DiagnosticArg::declaration_name(path.clone());

            return Ok(Some(DiagnosticNote::new(DiagnosticNoteKind::WriteFullPath).with_arg(path)));
        }

        let binding_context = self.binding_context(cancellation)?;

        for (path, union) in unions {
            let member = binding_context
                .lookup_member(union.into(), name.as_str())
                .map_err(binding_query_error)?;

            if matches!(member, MemberLookupResult::Found(AnySymbolId::UnionVariant(_))) {
                let path = DiagnosticName::qualified(&[path, DiagnosticName::of(&name)]);

                return Ok(Some(
                    DiagnosticNote::new(DiagnosticNoteKind::NameVariantByUnion)
                        .with_arg(DiagnosticArg::declaration_name(path)),
                ));
            }
        }

        if is_member {
            if name.as_str() == "new" {
                return Ok(Some(DiagnosticNote::new(DiagnosticNoteKind::ConstructWithoutNew)));
            }

            let meant = bray_members(name.as_str())
                .iter()
                .find(|member| selectable.contains_key(**member))
                .and_then(|member| SymbolName::try_new(*member));

            if let Some(meant) = meant {
                return Ok(Some(
                    DiagnosticNote::new(DiagnosticNoteKind::BraySpelling)
                        .with_arg(DiagnosticArg::declaration_name(DiagnosticName::of(&meant))),
                ));
            }
        }

        if !is_member && name.as_str() == "Some" {
            return Ok(Some(DiagnosticNote::new(DiagnosticNoteKind::WriteValueWithoutSome)));
        }

        if !is_member && let Some(spelling) = bray_spelling(name.as_str()) {
            return Ok(Some(
                DiagnosticNote::new(DiagnosticNoteKind::BraySpelling)
                    .with_arg(DiagnosticArg::declaration_name(spelling)),
            ));
        }

        let similar = selectable
            .into_iter()
            .filter_map(|(declared, path)| {
                Some((difference(name.as_str(), &declared)?, path.is_some(), declared, path))
            })
            .min_by(|left, right| (left.0, left.1, &left.2).cmp(&(right.0, right.1, &right.2)))
            .and_then(|(_, _, declared, path)| {
                path.or_else(|| SymbolName::try_new(declared.as_str()).map(|name| DiagnosticName::of(&name)))
            });

        if let Some(similar) = similar {
            return Ok(Some(
                DiagnosticNote::new(DiagnosticNoteKind::SimilarName).with_arg(DiagnosticArg::declaration_name(similar)),
            ));
        }

        Ok(is_assigned_by_statement.then(|| DiagnosticNote::new(DiagnosticNoteKind::WriteLet)))
    }

    /// Adds the names that the `using` declarations around `span` make available, with their full paths: what each one
    /// names itself and the members of it.
    fn add_names_through_usings(
        &self,
        selectable: &mut BTreeMap<String, Option<DiagnosticName>>,
        unions: &mut Vec<(DiagnosticName, UnionSymbolId)>,
        span: SourceSpan,
        fits: &impl Fn(SymbolKind) -> bool,
        cancellation: &CancellationToken,
    ) -> Result<(), FactQueryError> {
        let source = self.source(span.source_id()).expect("a diagnostic belongs to a source");
        let position = span.resolve(source).range().end();
        let syntax = self.syntax_at(span.source_id(), position, cancellation, QueryPriority::Interactive)?;

        let module = match syntax {
            Some(syntax) => self.module_around(syntax)?,
            None => None,
        };

        let Some(module) = module else {
            return Ok(());
        };

        let declarations = self.product_source_graph()?.declarations();
        let module_record = self.symbol_graph()?.module(module).expect("a module has a record");
        let binding_context = self.binding_context(cancellation)?;

        for part in module_record.module_parts() {
            for link in declarations.link_declarations(*part).unwrap_or_default() {
                let path = declarations
                    .declaration(*link)
                    .filter(|link| link.kind() == DeclarationKind::Using)
                    .and_then(|using| using.name())
                    .and_then(|name| name.as_path());

                let Some(path) = path else {
                    continue;
                };

                let path = path
                    .segments()
                    .iter()
                    .filter_map(|segment| SymbolName::try_new(segment.as_str()))
                    .collect::<Vec<_>>();

                let Some((last, parent)) = path.split_last() else {
                    continue;
                };

                for (parent, only) in [(parent, Some(last)), (path.as_slice(), None)] {
                    let members = using_path_candidates(&binding_context, module, parent, span, NameAccess::Public)
                        .map_err(binding_query_error)?;

                    let parent = parent.iter().map(DiagnosticName::of).collect::<Vec<_>>();

                    for (name, member) in members {
                        if only.is_none_or(|only| *only == name) && fits(member.kind()) {
                            let path =
                                DiagnosticName::qualified(&[parent.as_slice(), &[DiagnosticName::of(&name)]].concat());

                            if let AnySymbolId::Union(union) = member {
                                // The name of the union can also be what the program means.
                                unions.push((path.clone(), union));
                            }

                            selectable.insert(name.as_str().to_owned(), Some(path));
                        }
                    }
                }
            }
        }

        Ok(())
    }
}

/// Whether the text in `range` is the target of an assignment such as `count = 0;` and starts its statement.
fn is_assigned_by_statement(text: &str, range: TextRange) -> bool {
    let (Some(before), Some(after)) = (
        TextRange::new(TextSize::new(0), range.start()).slice_str(text),
        text.get(range.end().bytes() as usize..),
    ) else {
        return false;
    };

    let after = after.trim_start();

    before.trim_end().ends_with(['{', '}', ';']) && after.starts_with('=') && !after.starts_with("==")
}

/// Returns what Bray writes for a name that other languages have for the same thing.
fn bray_spelling(name: &str) -> Option<DiagnosticName> {
    let declared = match name {
        "null" | "NULL" | "nullptr" | "nil" | "None" | "undefined" => {
            return Some(DiagnosticName::keyword(SyntaxKind::NoneKeyword));
        }
        "Box" => return Some(DiagnosticName::keyword(SyntaxKind::BoxKeyword)),
        "this" => return Some(DiagnosticName::keyword(SyntaxKind::SelfValueKeyword)),
        "var" => return Some(DiagnosticName::keyword(SyntaxKind::LetKeyword)),
        "switch" => return Some(DiagnosticName::keyword(SyntaxKind::MatchKeyword)),
        "not" => return Some(DiagnosticName::keyword(SyntaxKind::BangToken)),
        "and" => return Some(DiagnosticName::keyword(SyntaxKind::AmpersandAmpersandToken)),
        "or" => return Some(DiagnosticName::keyword(SyntaxKind::PipePipeToken)),
        "str" | "String" => "string",
        "Bool" | "boolean" => "bool",
        "int" | "Int" | "integer" => "i32",
        "long" => "i64",
        "uint" => "u32",
        "byte" => "u8",
        "float" | "f32" => "r32",
        "double" | "f64" => "r64",
        "void" => "unit",
        "Err" => "Error",
        _ => return None,
    };

    SymbolName::try_new(declared).map(|declared| DiagnosticName::of(&declared))
}

/// Returns the names that Bray's collections and texts have for what other languages call `name`.
fn bray_members(name: &str) -> &'static [&'static str] {
    match name.to_lowercase().replace('_', "").as_str() {
        "add" => &["push", "insert"],
        "pushback" => &["push"],
        "extend" | "concat" => &["append"],
        "pushfront" | "prepend" | "unshift" => &["push_first"],
        "popback" => &["pop"],
        "popfront" | "shift" => &["pop_first"],
        "front" | "head" => &["first"],
        "back" => &["last"],
        "put" | "set" => &["insert"],
        "delete" | "erase" => &["remove"],
        "len" | "length" | "size" | "count" => &["len", "length"],
        "has" | "haskey" | "containskey" | "includes" => &["contains"],
        "upper" | "toupper" => &["to_uppercase"],
        "lower" | "tolower" => &["to_lowercase"],
        "strip" => &["trim"],
        "substr" | "substring" => &["slice"],
        "indexof" => &["find"],
        "chars" => &["characters"],
        "iter" | "intoiter" => &["iterate"],
        _ => &[],
    }
}

/// Returns how far `declared` is from `name`, or nothing when they have too little in common for one to be meant with the
/// other. The names can differ in case and `_`, by few letters, by letters at the end, such as `len` and `length`, or by
/// words at the start, such as `Map` and `HashMap`.
fn difference(name: &str, declared: &str) -> Option<(bool, usize)> {
    /// Too many unrelated names start with the same one or two letters.
    const SHORTEST_START: usize = 3;

    if name == declared {
        return None;
    }

    let ends_with_word = name.starts_with(char::is_uppercase) && declared.ends_with(name);

    let letters = |name: &str| name.to_lowercase().chars().filter(|letter| *letter != '_').collect::<Vec<_>>();

    let (name, declared) = (letters(name), letters(declared));

    let edits = edits_between(&name, &declared);

    if edits <= name.len().max(declared.len()) / 4 {
        return Some((false, edits));
    }

    let continues = name.starts_with(&declared) || declared.starts_with(&name);

    ((continues || ends_with_word) && name.len().min(declared.len()) >= SHORTEST_START).then_some((true, edits))
}

/// Counts the letters to add, remove, replace or exchange with their neighbor to get from one name to another.
fn edits_between(from: &[char], to: &[char]) -> usize {
    let mut rows = vec![(0..=to.len()).collect::<Vec<_>>()];

    for (row, letter) in from.iter().enumerate() {
        let previous = &rows[row];
        let mut current = vec![row + 1];

        for (column, other) in to.iter().enumerate() {
            let replaced = previous[column] + usize::from(letter != other);
            let mut fewest = replaced.min(previous[column + 1] + 1).min(current[column] + 1);

            if row > 0 && column > 0 && *letter == to[column - 1] && from[row - 1] == *other {
                fewest = fewest.min(rows[row - 1][column - 1] + 1);
            }

            current.push(fewest);
        }

        rows.push(current);
    }

    rows[from.len()][to.len()]
}

#[cfg(test)]
mod tests {
    use super::difference;

    #[test]
    fn names_are_similar_when_they_differ_by_few_letters_or_at_the_end() {
        for (name, declared) in [
            ("lenght", "length"),
            ("Lenght", "length"),
            ("list", "List"),
            ("prnt_line", "print_line"),
            ("println", "print_line"),
            ("printLine", "print_line"),
            ("pop", "pop_first"),
            ("push_back", "push"),
            ("len", "length"),
            ("Map", "HashMap"),
        ] {
            assert!(difference(name, declared).is_some(), "{name} and {declared}");
        }

        for (name, declared) in [
            ("get", "set"),
            ("size", "length"),
            ("i", "index"),
            ("first", "last"),
            ("name", "rename"),
            ("same", "same"),
        ] {
            assert!(difference(name, declared).is_none(), "{name} and {declared}");
        }
    }

    #[test]
    fn the_closest_name_differs_by_the_fewest_letters() {
        assert!(difference("distnace", "distance") < difference("distnace", "distances"));
        assert!(difference("println", "print_line") < difference("println", "print"));
        assert!(difference("pust", "push") < difference("pus", "push_first"));
    }
}
