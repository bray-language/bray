use bray_binder::BoundUnitConstructionError;
use bray_diagnostics::DiagnosticFailureValue;

use super::{diagnostic_binding_failure, diagnostic_symbol_capacity_failure};

#[test]
fn binding_construction_retains_capacity_cause() {
    let failure = diagnostic_binding_failure(&BoundUnitConstructionError::BoundTree(
        bray_bound_tree::BoundTreeBuildError::ArenaCapacityExceeded(bray_bound_tree::BoundNodeKind::Expression),
    ));

    assert_eq!(failure.as_str(), "binding_tree_capacity_exceeded");

    assert_eq!(failure.context()[0].name(), "node_kind");

    assert_eq!(failure.context()[0].value(), &DiagnosticFailureValue::Key("expression"));
}

#[test]
fn symbol_graph_failures_retain_exact_capacity_index() {
    let failure = diagnostic_symbol_capacity_failure(47);

    assert_eq!(
        failure.reason(),
        bray_diagnostics::DiagnosticSemanticQueryReason::SymbolCapacityExceeded
    );

    assert_eq!(failure.reason().category(), "symbol_capacity");
    assert!(failure.context().is_empty());

    assert_eq!(
        failure.presented_values(),
        [bray_diagnostics::DiagnosticPresentedValue::ActualValue(47)]
    );
}
