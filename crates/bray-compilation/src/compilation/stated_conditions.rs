//! The type conditions that the generic declarations around a unit state.

use bray_binder::SymbolQueryProvider;
use bray_bound_tree::BoundUnitKey;
use bray_checker::GenericConstraintScope;
use bray_symbols::{
    AnySymbolId, CheckedConstraint, CheckedConstraintKind, GenericConstraintsQuery, GenericOwnerId,
    GenericTypeConstraintsQuery, SymbolQueryRequest, TypeCondition, TypeId,
};

use super::Compilation;
use super::binder::{binding_query_error, symbol_ancestry};
use super::generic_constraint::{enclosing_header_type_constraints, generic_constraint_scope};
use crate::fact::{CancellationToken, FactQueryError};

impl Compilation {
    /// Returns the type conditions that the generic declarations around a unit and some static guards state. A condition
    /// about a type holds for every type that they state is equal to it. A type in the constraints of
    /// a declaration can't rely on any of them.
    pub(in crate::compilation) fn stated_type_conditions(
        &self,
        key: &BoundUnitKey,
        guards: &[CheckedConstraintKind],
        cancellation: &CancellationToken,
    ) -> Result<Vec<(TypeCondition, TypeId)>, FactQueryError> {
        let own = self
            .symbol_graph()?
            .symbol_for_key(key.declared_owner())
            .expect("a unit belongs to a declaration");

        self.type_conditions_with(own, Some(key), guards, cancellation)
    }

    /// Returns the type conditions that a declaration and the generic declarations around it state.
    pub(in crate::compilation) fn declared_type_conditions(
        &self,
        own: AnySymbolId,
        cancellation: &CancellationToken,
    ) -> Result<Vec<(TypeCondition, TypeId)>, FactQueryError> {
        self.type_conditions_with(own, None, &[], cancellation)
    }

    fn type_conditions_with(
        &self,
        own: AnySymbolId,
        unit: Option<&BoundUnitKey>,
        guards: &[CheckedConstraintKind],
        cancellation: &CancellationToken,
    ) -> Result<Vec<(TypeCondition, TypeId)>, FactQueryError> {
        let symbols = self.symbol_graph()?;
        let context = self.binding_context(cancellation)?;

        let mut conditions = Vec::new();
        let mut equalities = Vec::new();
        let mut stated = guards.to_vec();

        for owner in symbol_ancestry(symbols, own).into_iter().filter_map(GenericOwnerId::try_new) {
            let scope = match unit {
                Some(unit) => *generic_constraint_scope(&context, unit, owner)?.value(),
                None => GenericConstraintScope::Complete,
            };

            let kinds = |constraints: &[CheckedConstraint]| {
                constraints.iter().map(|constraint| constraint.kind()).collect::<Vec<_>>()
            };

            match scope {
                GenericConstraintScope::Complete => {
                    let constraints = context
                        .resolve_symbol_query(SymbolQueryRequest::<GenericConstraintsQuery>::new(owner))
                        .map_err(binding_query_error)?;

                    stated.extend(kinds(constraints.value().constraints()));
                }
                GenericConstraintScope::TypeHeader => {
                    let constraints = context
                        .resolve_symbol_query(SymbolQueryRequest::<GenericTypeConstraintsQuery>::new(owner))
                        .map_err(binding_query_error)?;

                    stated.extend(kinds(constraints.value().constraints()));
                }
                GenericConstraintScope::Unavailable => {}
            }
        }

        stated.extend(enclosing_header_type_constraints(&context, own)?);

        for constraint in stated {
            if let CheckedConstraintKind::TypeEquality { left, right } = constraint {
                equalities.push((left, right));
            }

            conditions.extend(self.condition_stated_by(constraint)?);
        }

        // A whole value ends its parts, so they can end wherever it can.
        for owner in symbol_ancestry(symbols, own) {
            if let Some((whole, part)) = self.whole_and_part(owner, cancellation)?
                && conditions.contains(&(TypeCondition::Disposable, whole))
            {
                conditions.push((TypeCondition::Disposable, part));
            }
        }

        // Equal types satisfy the same conditions, through any chain of stated equalities.
        let mut next = 0;

        while let Some(&(condition, subject)) = conditions.get(next) {
            for &(left, right) in &equalities {
                let other = match subject {
                    _ if subject == left => right,
                    _ if subject == right => left,
                    _ => continue,
                };

                if !conditions.contains(&(condition, other)) {
                    conditions.push((condition, other));
                }
            }

            next += 1;
        }

        Ok(conditions)
    }

    /// Returns the type condition that a constraint states or implies.
    pub(in crate::compilation) fn condition_stated_by(
        &self,
        constraint: CheckedConstraintKind,
    ) -> Result<Option<(TypeCondition, TypeId)>, FactQueryError> {
        Ok(match constraint {
            CheckedConstraintKind::Condition { condition, subject } => Some((condition, subject)),
            // A copyable type declares no finalizer or destructor, so it can end anywhere.
            CheckedConstraintKind::TraitSatisfaction { subject, application } => {
                let definition = self.semantic_value_store()?.trait_application_data(application).definition();

                self.is_copyable_trait(definition)?
                    .then_some((TypeCondition::Disposable, subject))
            }
            CheckedConstraintKind::TypeEquality { .. } | CheckedConstraintKind::Predicate(_) => None,
        })
    }
}

/// Returns the conditions that a list of checked constraints states.
pub(super) fn stated_conditions(
    constraints: &[CheckedConstraint],
) -> impl Iterator<Item = (TypeCondition, TypeId)> + '_ {
    constraints.iter().filter_map(|constraint| constraint.condition_requirement())
}
