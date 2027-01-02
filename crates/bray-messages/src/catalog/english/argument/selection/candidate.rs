use super::super::interface::{
    format_english_interface_symbol_identity, format_english_interface_symbol_kind, interface_symbol_identity_text,
};
use super::super::source::format_english_type;
use bray_diagnostics::DiagnosticInterfaceSymbolIdentity;

pub(crate) fn format_english_selection_candidates(
    candidates: &bray_diagnostics::DiagnosticSelectionCandidates,
) -> String {
    let mut rendered = candidates
        .candidates()
        .iter()
        .map(format_english_selection_candidate)
        .collect::<Vec<_>>();

    if candidates.omitted_count() != 0 {
        rendered.push(format!(
            "{} additional candidate{}",
            candidates.omitted_count(),
            if candidates.omitted_count() == 1 {
                ""
            } else {
                "s"
            }
        ));
    }

    match rendered.as_slice() {
        [] => "no candidates".to_owned(),
        [only] => only.clone(),
        [first, second] => format!("{first} and {second}"),
        [leading @ .., final_candidate] => {
            format!("{}, and {final_candidate}", leading.join(", "))
        }
    }
}

pub(crate) fn format_english_selection_rejections(
    rejections: &bray_diagnostics::DiagnosticSelectionRejections,
) -> String {
    let mut rendered = rejections
        .rejections()
        .iter()
        .map(|rejection| {
            format!(
                "{}: {}",
                format_english_selection_candidate(rejection.candidate()),
                format_english_selection_rejection_reason(rejection.reason())
            )
        })
        .collect::<Vec<_>>();

    if rejections.omitted_count() != 0 {
        rendered.push(format!(
            "{} additional rejected candidate{}",
            rejections.omitted_count(),
            if rejections.omitted_count() == 1 {
                ""
            } else {
                "s"
            }
        ));
    }

    match rendered.as_slice() {
        [] => "no rejected candidates".to_owned(),
        [only] => only.clone(),
        [first, second] => format!("{first} and {second}"),
        [leading @ .., final_rejection] => {
            format!("{}, and {final_rejection}", leading.join(", "))
        }
    }
}

fn format_english_selection_rejection_reason(reason: &bray_diagnostics::DiagnosticSelectionRejectionReason) -> String {
    use bray_diagnostics::{
        DiagnosticReceiverCapability as Capability, DiagnosticReceiverMode as Mode,
        DiagnosticSelectionRejectionReason as Reason,
    };

    match reason {
        Reason::GenericArgumentCount { provided, maximum } => {
            format!("the call supplies {provided} generic arguments but accepts at most {maximum}")
        }
        Reason::ReceiverPresence { provided, required } => match (*provided, *required) {
            (true, false) => "the call supplies a receiver but this candidate has none".to_owned(),
            (false, true) => "the call has no receiver but this candidate requires one".to_owned(),
            _ => "the call and candidate disagree about receiver presence".to_owned(),
        },
        Reason::ReceiverType { provided, required } => format!(
            "the receiver has type {} but this candidate requires {}",
            format_english_type(provided),
            format_english_type(required)
        ),
        Reason::ReceiverCapability {
            provided: Capability::Shared | Capability::Mutable,
            required: Mode::Consuming | Mode::ConsumingMutable,
        } => "the receiver is borrowed but this candidate needs to own the value".to_owned(),
        // A candidate that only reads its receiver accepts every receiver, so this one changes it.
        Reason::ReceiverCapability { .. } => {
            "the receiver can't be changed here but this candidate changes it".to_owned()
        }
        Reason::CallableArgument(reason) => format_english_callable_argument_rejection(reason),
        Reason::OperandTypes { provided } => format!(
            "the supplied operand types are ({})",
            provided.iter().map(format_english_type).collect::<Vec<_>>().join(", ")
        ),
        Reason::ConstructionInput(reason) => format_english_construction_input_rejection(reason),
        Reason::PredicateOutsideContract => "a predicate can only be called in a contract expression".to_owned(),
        Reason::TypeConditionOutsideWith => "a type condition can only be a whole item of a with clause".to_owned(),
        Reason::ExpressionForm => "the operation does not match this expression form".to_owned(),
        Reason::RequiredImplementation => "a required implementation is unavailable for the supplied types".to_owned(),
        Reason::RequiredLanguageOperation => {
            "a required language operation is unavailable for the supplied types".to_owned()
        }
    }
}

/// Describes an argument without a name where nothing takes one.
fn format_english_unexpected_position(
    what: &str,
    ordinal: u64,
    name: Option<&bray_diagnostics::DiagnosticName>,
) -> String {
    let position = ordinal.saturating_add(1);

    match name {
        Some(name) => format!("{what} {position} lacks its name {name}"),
        None => format!("{what} {position} is one too many"),
    }
}

fn format_english_callable_argument_rejection(
    reason: &bray_diagnostics::DiagnosticCallableArgumentRejection,
) -> String {
    use bray_diagnostics::DiagnosticCallableArgumentRejection as Reason;

    match reason {
        Reason::PositionalAfterNamed { ordinal } => {
            format!("argument {} is positional after a named argument", ordinal.saturating_add(1))
        }
        Reason::UnknownName { provided, accepted } => format!(
            "argument name {provided} is not accepted. Candidate parameter names are {}",
            super::super::source::join_text(accepted, ", ")
        ),
        Reason::PositionalUnavailable { ordinal, name } => {
            format_english_unexpected_position("argument", *ordinal, name.as_ref())
        }
        Reason::Duplicate { name, ordinal } => format!(
            "argument {} supplies {} more than once",
            ordinal.saturating_add(1),
            name.as_ref()
                .map_or("the same parameter", bray_diagnostics::DiagnosticName::as_str)
        ),
        Reason::Type { name, ordinal, expected, actual } => format!(
            "argument {}{} has type {} but requires {}",
            ordinal.saturating_add(1),
            name.as_ref().map_or_else(String::new, |name| format!(" ({name})")),
            format_english_type(actual),
            format_english_type(expected)
        ),
        Reason::Missing { name, ordinal, expected } => format!(
            "required parameter {name} at position {} with type {} is missing",
            ordinal.saturating_add(1),
            format_english_type(expected)
        ),
    }
}

fn format_english_construction_input_rejection(
    reason: &bray_diagnostics::DiagnosticConstructionInputRejection,
) -> String {
    use bray_diagnostics::DiagnosticConstructionInputRejection as Reason;

    match reason {
        Reason::PositionalAfterNamed => "a positional input follows a named input".to_owned(),
        Reason::UnknownName { provided, accepted } => format!(
            "input name {provided} is not accepted. Candidate input names are {}",
            super::super::source::join_text(accepted, ", ")
        ),
        Reason::PositionalUnavailable { ordinal, name } => {
            format_english_unexpected_position("input", *ordinal, name.as_ref())
        }
        Reason::Duplicate { name, ordinal } => format!(
            "input {} supplies {} more than once",
            ordinal.saturating_add(1),
            name.as_ref()
                .map_or("the same construction input", bray_diagnostics::DiagnosticName::as_str)
        ),
        Reason::Type { name, ordinal, expected, actual } => format!(
            "input {}{} has type {} but requires {}",
            ordinal.saturating_add(1),
            name.as_ref().map_or_else(String::new, |name| format!(" ({name})")),
            format_english_type(actual),
            format_english_type(expected)
        ),
        Reason::Missing { name, ordinal, expected } => format!(
            "required input {name} at position {} with type {} is missing",
            ordinal.saturating_add(1),
            format_english_type(expected)
        ),
    }
}

fn format_english_selection_candidate(candidate: &bray_diagnostics::DiagnosticSelectionCandidate) -> String {
    use bray_diagnostics::DiagnosticSelectionCandidateIdentity as Identity;
    use bray_diagnostics::DiagnosticSelectionCandidateSignature as Signature;

    let identity = match candidate.identity() {
        Identity::BuiltIn => "built-in operation".to_owned(),
        Identity::Declaration(identity) => format_selection_declaration_identity(identity),
        Identity::NamedDeclaration { identity, name } => {
            format!("{name} ({})", format_named_declaration(identity))
        }
        Identity::Iteration { iterable, iterator } => format!(
            "iteration implementations {} and {}",
            format_selection_declaration_identity(iterable),
            format_selection_declaration_identity(iterator)
        ),
        Identity::ExpressionValue => "callable expression value".to_owned(),
        Identity::PatternValue => "callable pattern value".to_owned(),
        Identity::LocalValue => "local callable value".to_owned(),
        Identity::SurfaceValue(identity) => {
            format!("callable value {}", format_selection_declaration_identity(identity))
        }
        Identity::NamedSurfaceValue { identity, name } => {
            format!("callable value {name} ({})", format_named_declaration(identity))
        }
    };

    let signature = match candidate.signature() {
        Signature::Callable { parameter_types, result_type } => {
            let parameters = parameter_types.iter().map(format_english_type).collect::<Vec<_>>().join(", ");

            format!("({parameters}) -> {}", format_english_type(result_type))
        }
        Signature::Operation { operand_types, result_type } => {
            let operands = operand_types.iter().map(format_english_type).collect::<Vec<_>>().join(", ");

            result_type.as_ref().map_or_else(
                || format!("({operands})"),
                |result| format!("({operands}) -> {}", format_english_type(result)),
            )
        }
        Signature::Iteration { source_type, cursor_type, element_type } => format!(
            "{} through {} produces {}",
            format_english_type(source_type),
            format_english_type(cursor_type),
            format_english_type(element_type)
        ),
    };

    format!("{identity} with signature {signature}")
}

/// Describes a declaration whose name is shown next to it. Only a module says more about where it is.
fn format_named_declaration(identity: &DiagnosticInterfaceSymbolIdentity) -> String {
    use bray_diagnostics::DiagnosticInterfaceSymbolIdentity as Identity;

    let (owner, kind) = match identity {
        Identity::SourceDeclaration { owner, kind, .. } | Identity::Declaration { owner, kind, .. } => {
            (Some(owner), kind)
        }
        Identity::CompilerKnownDeclaration { kind, .. } => (None, kind),
        _ => return format_english_interface_symbol_identity(identity),
    };

    let kind = format_english_interface_symbol_kind(*kind);

    match owner {
        Some(owner) if matches!(**owner, Identity::Module { .. }) => {
            format!("{kind} in {}", interface_symbol_identity_text(owner))
        }
        _ => kind.to_string(),
    }
}

/// Returns the path that source uses for a declaration, when each part of it has a name.
fn named_path(identity: &DiagnosticInterfaceSymbolIdentity) -> Option<String> {
    use bray_diagnostics::DiagnosticInterfaceDeclarationIdentity as DeclarationIdentity;
    use bray_diagnostics::DiagnosticInterfaceSymbolIdentity as Identity;

    match identity {
        Identity::Module { owner, path } => {
            let path = super::super::source::join_text(path, ".");

            match &**owner {
                // The modules of the standard library already begin with the name of their package.
                Identity::Package(package) if !format!("{path}.").starts_with(&format!("{package}.")) => {
                    Some(format!("{package}.{path}"))
                }
                _ => Some(path),
            }
        }
        Identity::Declaration {
            owner, identity: DeclarationIdentity::Name(name), ..
        } => Some(format!("{}.{name}", named_path(owner)?)),
        _ => None,
    }
}

fn format_selection_declaration_identity(identity: &DiagnosticInterfaceSymbolIdentity) -> String {
    use bray_diagnostics::DiagnosticInterfaceDeclarationIdentity as DeclarationIdentity;
    use bray_diagnostics::DiagnosticInterfaceSymbolIdentity as Identity;

    if let Identity::Declaration { .. } = identity
        && let Some(path) = named_path(identity)
    {
        return path;
    }

    let is_numbered =
        |owner: &Identity| matches!(owner, Identity::Declaration { identity: DeclarationIdentity::Ordinal(_), .. });

    match identity {
        Identity::SourceDeclaration { .. } => format_named_declaration(identity),
        // A number of the owner means nothing to a reader.
        Identity::Declaration {
            owner, identity: DeclarationIdentity::Name(name), ..
        } if is_numbered(owner) => {
            format!("{name} ({})", format_named_declaration(identity))
        }
        Identity::Declaration {
            owner,
            kind,
            identity: DeclarationIdentity::Ordinal(_),
        } => match named_path(owner) {
            Some(path) => format!("{} of {path}", format_english_interface_symbol_kind(*kind)),
            None => format_named_declaration(identity),
        },
        _ => format_english_interface_symbol_identity(identity),
    }
}
