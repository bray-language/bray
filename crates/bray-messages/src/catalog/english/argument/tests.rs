use bray_diagnostics::{
    DiagnosticArgValue, DiagnosticArtifactKind, DiagnosticCallableOverloadArm, DiagnosticCallableOverloadProblem,
    DiagnosticInterfaceDeclarationIdentity, DiagnosticInterfaceLimit, DiagnosticInterfaceSymbolIdentity,
    DiagnosticInterfaceSymbolKind, DiagnosticInterfaceSynthesizedIdentity, DiagnosticIoErrorKind,
    DiagnosticLinkInputKind, DiagnosticLinkRequirement, DiagnosticSelectionCandidate,
    DiagnosticSelectionCandidateIdentity, DiagnosticSelectionCandidateSignature, DiagnosticSelectionCandidates,
    DiagnosticType,
};
use bray_source::{
    SourceId, SourceIdentity, SourceInputKind, SourceLocation, SourceOrigin, SourceSnapshot, SourceSpan, SourceVersion,
    TextRange, TextSize,
};
use bray_syntax::SyntaxKind;

use super::format_value;

#[test]
fn bitcode_labels_do_not_assume_a_backend() {
    for value in [
        DiagnosticArgValue::ArtifactKind(DiagnosticArtifactKind::BackendBitcode),
        DiagnosticArgValue::LinkInputKind(DiagnosticLinkInputKind::Bitcode),
        DiagnosticArgValue::LinkRequirement(DiagnosticLinkRequirement::InputBitcode),
    ] {
        assert_eq!(format_value(&value), "bitcode");
    }
}

#[test]
fn representative_values_render_in_english() {
    for (value, expected) in [
        (DiagnosticArgValue::Byte(0xff), "0xFF"),
        (DiagnosticArgValue::Character('x'), "'x'"),
        (
            DiagnosticArgValue::IoErrorKind(DiagnosticIoErrorKind::PermissionDenied),
            "permission denied",
        ),
        (
            DiagnosticArgValue::SourceInputKind(SourceInputKind::GeneratedText),
            "generated text",
        ),
        (DiagnosticArgValue::SyntaxKind(SyntaxKind::FuncKeyword), "'func'"),
        (DiagnosticArgValue::SyntaxKind(SyntaxKind::EnterKeyword), "'enter'"),
        (
            DiagnosticArgValue::TokenText(crate::test_support::snippet("main\n")),
            "'main...'",
        ),
        (DiagnosticArgValue::WorkerCount(4), "4"),
        (
            DiagnosticArgValue::InterfaceLimit(DiagnosticInterfaceLimit::SemanticTypeDepth),
            "semantic type depth",
        ),
    ] {
        assert_eq!(format_value(&value), expected);
    }
}

#[test]
fn nested_interface_symbol_identities_render_as_one_semantic_path() {
    let identity = DiagnosticInterfaceSymbolIdentity::Synthesized {
        owner: Box::new(DiagnosticInterfaceSymbolIdentity::Declaration {
            owner: Box::new(DiagnosticInterfaceSymbolIdentity::Package(crate::test_support::name(
                "example.math",
            ))),
            kind: DiagnosticInterfaceSymbolKind::Function,
            identity: DiagnosticInterfaceDeclarationIdentity::Name(crate::test_support::name("sum")),
        }),
        identity: DiagnosticInterfaceSynthesizedIdentity::CallableParameter(2),
    };

    assert_eq!(
        format_value(&DiagnosticArgValue::InterfaceSymbolIdentity(identity),),
        "'example.math::function sum::callable parameter 2'"
    );
}

#[test]
fn callable_overload_problems_render_exact_arm_signatures() {
    let arm = DiagnosticCallableOverloadArm::new(
        DiagnosticInterfaceSymbolIdentity::Package(crate::test_support::name("example.first")),
        false,
        vec![DiagnosticType::Boolean],
        DiagnosticType::Unit,
    );

    let conflicting = DiagnosticCallableOverloadArm::new(
        DiagnosticInterfaceSymbolIdentity::Package(crate::test_support::name("example.second")),
        false,
        vec![DiagnosticType::Boolean],
        DiagnosticType::Unit,
    );

    assert_eq!(
        format_value(&DiagnosticArgValue::CallableOverloadProblem(
            DiagnosticCallableOverloadProblem::ConflictingSignatures { arm, conflicting },
        ),),
        "'example.first' with signature (bool) -> unit has the same call surface as 'example.second' with signature (bool) -> unit"
    );
}

#[test]
fn source_locations_format_as_line_column_ranges() {
    let snapshot = match SourceSnapshot::new(
        SourceId::new(0),
        SourceIdentity::new(0),
        SourceOrigin::file("main.bray"),
        SourceVersion::new(0),
        "ok\n$",
    ) {
        Ok(snapshot) => snapshot,
        Err(error) => panic!("test source should fit in TextSize: {error:?}"),
    };

    let span = SourceSpan::from_text(snapshot.source_id(), TextRange::new(TextSize::new(3), TextSize::new(4)));

    let location = match SourceLocation::resolve(&snapshot, span) {
        Some(location) => location,
        None => panic!("test span should resolve"),
    };

    assert_eq!(super::format_source_location(location), "main.bray:2:1..2:1");
}

#[test]
fn imported_candidates_show_the_path_that_source_uses() {
    let constructor = (
        DiagnosticInterfaceSymbolKind::Constructor,
        DiagnosticInterfaceDeclarationIdentity::Ordinal(0),
    );

    let member = (
        DiagnosticInterfaceSymbolKind::TypeCallableMember,
        DiagnosticInterfaceDeclarationIdentity::Name(crate::test_support::name("sum")),
    );

    for (module, (kind, identity), shown) in [
        (["example", "math"], member.clone(), "example.math.Vector.sum"),
        (["tools", "math"], member, "example.tools.math.Vector.sum"),
        (["tools", "math"], constructor, "constructor of example.tools.math.Vector"),
    ] {
        let candidate = DiagnosticSelectionCandidate::new(
            DiagnosticSelectionCandidateIdentity::Declaration(DiagnosticInterfaceSymbolIdentity::Declaration {
                owner: Box::new(DiagnosticInterfaceSymbolIdentity::Declaration {
                    owner: Box::new(DiagnosticInterfaceSymbolIdentity::Module {
                        owner: Box::new(DiagnosticInterfaceSymbolIdentity::Package(crate::test_support::name(
                            "example",
                        ))),
                        path: module.map(crate::test_support::name).into(),
                    }),
                    kind: DiagnosticInterfaceSymbolKind::Struct,
                    identity: DiagnosticInterfaceDeclarationIdentity::Name(crate::test_support::name("Vector")),
                }),
                kind,
                identity,
            }),
            DiagnosticSelectionCandidateSignature::Callable {
                parameter_types: Box::new([DiagnosticType::I32]),
                result_type: DiagnosticType::I32,
            },
        );

        assert_eq!(
            format_value(&DiagnosticArgValue::SelectionCandidates(DiagnosticSelectionCandidates::new([
                candidate
            ]))),
            format!("{shown} with signature (i32) -> i32")
        );
    }
}

#[test]
fn imported_candidates_show_their_name_without_the_number_of_their_owner() {
    let candidate = DiagnosticSelectionCandidate::new(
        DiagnosticSelectionCandidateIdentity::Declaration(DiagnosticInterfaceSymbolIdentity::Declaration {
            owner: Box::new(DiagnosticInterfaceSymbolIdentity::Declaration {
                owner: Box::new(DiagnosticInterfaceSymbolIdentity::Package(crate::test_support::name(
                    "example.math",
                ))),
                kind: DiagnosticInterfaceSymbolKind::InherentImplementation,
                identity: DiagnosticInterfaceDeclarationIdentity::Ordinal(5),
            }),
            kind: DiagnosticInterfaceSymbolKind::TypeCallableMember,
            identity: DiagnosticInterfaceDeclarationIdentity::Name(crate::test_support::name("sum")),
        }),
        DiagnosticSelectionCandidateSignature::Callable {
            parameter_types: Box::new([DiagnosticType::I32]),
            result_type: DiagnosticType::I32,
        },
    );

    assert_eq!(
        format_value(&DiagnosticArgValue::SelectionCandidates(DiagnosticSelectionCandidates::new([
            candidate
        ]))),
        "sum (member function) with signature (i32) -> i32"
    );
}
