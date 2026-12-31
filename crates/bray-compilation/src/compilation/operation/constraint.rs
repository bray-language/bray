use bray_binder::{BindingQueryContext, SymbolQueryProvider};
use bray_diagnostics::{DiagnosticBag, DiagnosticResult};

use bray_bound_tree::{BoundUnitKey, BoundUnitKind};
use bray_checker::GenericConstraintScope;
use bray_symbols::{
    AnySymbolId, CheckedConstraint, CheckedConstraintKind, GenericConstraintsQuery, GenericDeclarationTemplateQuery,
    GenericOwnerId, GenericTypeConstraintsQuery, ImplementationSymbolId, SelfTypeContext, SymbolOrdinal,
    SymbolQueryRequest, TraitApplicationData, TraitSymbolId, TypeData,
};

use crate::compilation::binder::{
    CompilationBindingContext, binding_query_error, enclosing_static_guards, symbol_ancestry,
};
use crate::compilation::generic_constraint::{
    enclosing_header_constraints, has_constraints_of, implementation_header_constraints,
    is_in_constrained_callable_type,
};
use crate::compilation::substitution::identity_substitution;
use crate::compilation::trait_refinement::applied_refined_trait_application;
use crate::fact::FactQueryError;

/// Returns the constraints in force in a unit: those of the declarations around it, and those that its place gives it.
pub(in crate::compilation) fn unit_generic_constraints(
    binding_context: &CompilationBindingContext<'_>,
    key: &BoundUnitKey,
    diagnostics: &mut DiagnosticBag,
) -> Result<Vec<CheckedConstraint>, FactQueryError> {
    let owner = binding_context
        .symbols()
        .symbol_for_key(key.declared_owner())
        .expect("a checked unit retains its declaration");

    // A clause can't rely on its own predicates while they are checked.
    let mut result = generic_constraints_of(binding_context, owner, diagnostics, |owner| {
        Ok(if is_in_constrained_callable_type(binding_context, key, owner)? {
            GenericConstraintScope::Unavailable
        } else if has_constraints_of(binding_context, key, owner)? {
            GenericConstraintScope::Complete
        } else {
            GenericConstraintScope::TypeHeader
        })
    })?;

    let (placed, reported) = placement_constraints(binding_context, key, result.len())?.into_parts();

    result.extend(placed);
    diagnostics.extend(reported);

    normalized(binding_context, result, diagnostics)
}

/// Returns the constraints that hold in a unit because of its place, numbered from `first`. Inside a trait, `Self`
/// implements the trait. Inside an implementation, the clauses of the types in its header hold. A contract clause inside
/// `when(...)` groups has the conditions of their static guards.
pub(in crate::compilation) fn placement_constraints(
    binding_context: &CompilationBindingContext<'_>,
    key: &BoundUnitKey,
    first: usize,
) -> Result<DiagnosticResult<Vec<CheckedConstraint>>, FactQueryError> {
    let owner = binding_context
        .symbols()
        .symbol_for_key(key.declared_owner())
        .expect("a checked unit retains its declaration");

    let mut found = if key.kind() == BoundUnitKind::ContractClause || key.callable_type_header().is_some() {
        enclosing_static_guards(binding_context, key).map_err(binding_query_error)?
    } else {
        Vec::new()
    };

    // The constraints of the trait's own parameters come before anything that implements it.
    if key.kind() != BoundUnitKind::Constraint
        && let Some(definition) = enclosing_trait(binding_context, owner)
        && !is_in_constrained_callable_type(binding_context, key, generic_owner(definition))?
    {
        found.push(own_trait(binding_context, definition)?);
    }

    Ok(enclosing_header_constraints(binding_context, owner)?.map(|header| {
        found.extend(header);

        numbered(found, first)
    }))
}

/// Returns the constraints that hold where a declaration writes types because of its place, as
/// [`placement_constraints`] does for a unit.
pub(in crate::compilation) fn declaration_placement_constraints(
    binding_context: &CompilationBindingContext<'_>,
    declaration: AnySymbolId,
) -> Result<DiagnosticResult<Vec<CheckedConstraint>>, FactQueryError> {
    let mut found = enclosing_trait(binding_context, declaration)
        .map(|definition| own_trait(binding_context, definition))
        .transpose()?
        .into_iter()
        .collect::<Vec<_>>();

    let header = match ImplementationSymbolId::try_from_any(declaration) {
        Some(implementation) => implementation_header_constraints(binding_context, implementation)?,
        None => enclosing_header_constraints(binding_context, declaration)?,
    };

    Ok(header.map(|header| {
        found.extend(header);

        numbered(found, 0)
    }))
}

fn numbered(constraints: Vec<CheckedConstraintKind>, first: usize) -> Vec<CheckedConstraint> {
    constraints
        .into_iter()
        .enumerate()
        .map(|(index, kind)| {
            let ordinal = u32::try_from(first + index).expect("the constraints of a unit fit in u32");

            CheckedConstraint::from_kind(SymbolOrdinal::new(ordinal), kind)
        })
        .collect()
}

fn enclosing_trait(binding_context: &CompilationBindingContext<'_>, owner: AnySymbolId) -> Option<TraitSymbolId> {
    symbol_ancestry(binding_context.symbols(), owner)
        .into_iter()
        .find_map(|symbol| match symbol {
            AnySymbolId::Trait(definition) => Some(definition),
            _ => None,
        })
}

fn generic_owner(definition: TraitSymbolId) -> GenericOwnerId {
    GenericOwnerId::try_new(definition.into()).expect("a trait owns generic parameters")
}

/// Says that `Self` implements a trait, for the trait's own generic parameters.
fn own_trait(
    binding_context: &CompilationBindingContext<'_>,
    definition: TraitSymbolId,
) -> Result<CheckedConstraintKind, FactQueryError> {
    let values = binding_context.semantic_values();
    let owner = generic_owner(definition);

    let declaration = binding_context
        .resolve_symbol_query(SymbolQueryRequest::<GenericDeclarationTemplateQuery>::new(owner))
        .map_err(binding_query_error)?;

    let application = values.intern_trait_application(TraitApplicationData::new(
        definition,
        identity_substitution(values, owner, declaration.value().parameters())?,
    ))?;

    // A refinement adds promises to the trait that it refines, so its `Self` implements that trait.
    let application = applied_refined_trait_application(binding_context, application)
        .map_err(binding_query_error)?
        .unwrap_or(application);

    let subject = values.intern_type(TypeData::ContextualSelf(SelfTypeContext::Trait(definition)))?;

    Ok(CheckedConstraintKind::TraitSatisfaction { subject, application })
}

/// Returns the constraints of a declaration and of the declarations around it, with the types that they make equal
/// replaced by the same one.
pub(in crate::compilation) fn enclosing_generic_constraints(
    binding_context: &CompilationBindingContext<'_>,
    owner: AnySymbolId,
    diagnostics: &mut DiagnosticBag,
) -> Result<Vec<CheckedConstraint>, FactQueryError> {
    let mut result =
        generic_constraints_of(binding_context, owner, diagnostics, |_| Ok(GenericConstraintScope::TypeHeader))?;

    let (header, reported) = enclosing_header_constraints(binding_context, owner)?.into_parts();

    result.extend(numbered(header, result.len()));
    diagnostics.extend(reported);

    normalized(binding_context, result, diagnostics)
}

/// Returns the constraints of a declaration and of the declarations around it, as they state them, as far as `scope`
/// lets the caller rely on them.
fn generic_constraints_of(
    binding_context: &CompilationBindingContext<'_>,
    mut owner: AnySymbolId,
    diagnostics: &mut DiagnosticBag,
    scope: impl Fn(GenericOwnerId) -> Result<GenericConstraintScope, FactQueryError>,
) -> Result<Vec<CheckedConstraint>, FactQueryError> {
    let mut result = Vec::new();

    loop {
        if let Some(generic_owner) = GenericOwnerId::try_new(owner) {
            let constraints = match scope(generic_owner)? {
                GenericConstraintScope::Unavailable => None,
                GenericConstraintScope::TypeHeader => Some(binding_context.resolve_symbol_query(SymbolQueryRequest::<
                    GenericTypeConstraintsQuery,
                >::new(
                    generic_owner
                ))),
                GenericConstraintScope::Complete => Some(binding_context.resolve_symbol_query(SymbolQueryRequest::<
                    GenericConstraintsQuery,
                >::new(
                    generic_owner
                ))),
            };

            if let Some(constraints) = constraints.transpose().map_err(binding_query_error)? {
                *diagnostics = diagnostics.merged(constraints.diagnostics());

                result.extend(constraints.value().constraints());
            }
        }

        let Some(container) = binding_context.symbols().containing_symbol(owner) else {
            break;
        };

        owner = container;
    }

    Ok(result)
}

fn normalized(
    binding_context: &CompilationBindingContext<'_>,
    mut result: Vec<CheckedConstraint>,
    diagnostics: &mut DiagnosticBag,
) -> Result<Vec<CheckedConstraint>, FactQueryError> {
    let checker =
        crate::compilation::checker::CompilationCheckerContext::new(*binding_context).with_type_constraints(&result);

    let mut normalizer = bray_checker::TypeNormalizer::new(&checker, None);

    for constraint in &mut result {
        *constraint = normalizer.normalize_constraint(*constraint)?;
    }

    diagnostics.extend(normalizer.take_diagnostics());

    Ok(result)
}

/// Returns what constraints say, as evidence for the implementations that they select.
pub(super) fn constraint_evidence(constraints: &[CheckedConstraint]) -> Vec<CheckedConstraintKind> {
    constraints.iter().map(|constraint| constraint.kind()).collect()
}
