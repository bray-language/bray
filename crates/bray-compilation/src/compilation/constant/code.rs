use bray_bound_tree::{BoundUnitKey, BoundUnitKind};
use bray_declarations::SyntaxAnchor;
use bray_package_interface::InterfaceConstantCode;
use bray_symbols::{
    AnySymbolId, CallableAbi, CallableConstness, CallableExecution, CallableTrust, CallableTypeData, ConstantCode,
    GenericOwnerId, SelfTypeContext, TypeData,
};
use bray_syntax::{SyntaxWalkControl, SyntaxWalkEvent, walk_syntax_node};

use crate::compilation::Compilation;
use crate::compilation::binder::{CompilationBindingContext, binding_query_error};
use crate::fact::{CancellationToken, FactQueryError, ImportedConstantCodeAddress};

impl Compilation {
    /// Returns a lambda expression, a constant expression or a predicate constraint as code inside the declaration around it, so with the generic
    /// parameters of the declaration as their own arguments.
    pub(in crate::compilation) fn constant_code(
        &self,
        unit: &BoundUnitKey,
        cancellation: &CancellationToken,
    ) -> Result<ConstantCode, FactQueryError> {
        let symbols = self.symbol_graph()?;
        let values = self.semantic_value_store()?;

        let owner = symbols
            .symbol_for_key(unit.declared_owner())
            .expect("code has a declaration around it");

        let ordinal = self.syntax_ordinal(owner, unit.source())?;

        let ty = if unit.kind() == BoundUnitKind::AnonymousCallable {
            self.anonymous_callable_type(unit, cancellation)?
        } else {
            let result = if unit.kind() == BoundUnitKind::Constraint {
                self.target_property_type(bray_target::TargetPropertyKind::ScalarBool)?
            } else {
                self.initializer_type(unit, cancellation)?
            };

            values
                .intern_type(TypeData::Callable(CallableTypeData::new(
                    [],
                    result,
                    CallableConstness::Constant,
                    CallableTrust::Safe,
                    CallableAbi::Bray,
                    CallableExecution::Synchronous,
                )))
                .map_err(FactQueryError::SemanticValueStore)?
        };

        self.state
            .constant_code_units
            .lock()
            .unwrap_or_else(|_| constant_code_poisoned())
            .entry((owner, ordinal))
            .or_default()
            .insert(ty, unit.clone());

        // A default value or a parameter has the generic parameters of the declaration that it belongs to.
        let generic_owner = std::iter::successors(Some(owner), |symbol| symbols.containing_symbol(*symbol))
            .find_map(GenericOwnerId::try_new)
            .expect("code stands in a declaration that can be generic");

        let trait_self = match symbols.enclosing_self_type_context(owner) {
            Some(SelfTypeContext::Trait(definition)) => Some(self.open_trait_self(definition, unit, cancellation)?),
            _ => None,
        };

        Ok(ConstantCode {
            owner,
            ordinal,
            ty,
            substitution: self.own_arguments(generic_owner, unit, cancellation)?,
            trait_self,
        })
    }

    /// Returns the source of some code, unless it comes from another package.
    pub(in crate::compilation) fn constant_code_unit(&self, code: &ConstantCode) -> Option<BoundUnitKey> {
        let units = self
            .state
            .constant_code_units
            .lock()
            .unwrap_or_else(|_| constant_code_poisoned());

        let units = units.get(&(code.owner, code.ordinal))?;

        if units.len() == 1 {
            return units.values().next().cloned();
        }

        // The expression is an argument for several const parameters, and the code is its value for one of them.
        let values = self.semantic_value_store().expect("code belongs to a semantic value store");

        let (_, unit) = units
            .iter()
            .find(|(ty, _)| values.substitute_type(**ty, code.substitution) == Ok(code.ty))
            .unwrap_or_else(|| panic!("a unit has the type of its code: {code:?}"));

        Some(unit.clone())
    }

    /// Returns the number of a syntax node among the nodes of the declaration that it stands in.
    pub(in crate::compilation) fn syntax_ordinal(
        &self,
        owner: AnySymbolId,
        node: SyntaxAnchor,
    ) -> Result<u32, FactQueryError> {
        let symbols = self.symbol_graph()?;

        // A default value and a clause have no declaration syntax of their own.
        let declaration = std::iter::successors(Some(owner), |symbol| symbols.containing_symbol(*symbol))
            .find_map(|symbol| {
                symbols.declaration_syntax_anchor(symbol).filter(|anchor| {
                    anchor.source_id() == node.source_id()
                        && anchor.full_range().start() <= node.full_range().start()
                        && node.full_range().end() <= anchor.full_range().end()
                })
            })
            .expect("the source of a declaration contains the code of the declaration");

        let root = self
            .syntax(node)
            .find_node(
                declaration.source_id(),
                declaration.syntax_kind(),
                declaration.full_range(),
                declaration.is_recovered(),
            )
            .expect("a declaration has its syntax");

        let mut ordinal = 0;
        let mut found = false;

        walk_syntax_node(&root, |event| {
            let SyntaxWalkEvent::EnterNode(candidate) = event else {
                return SyntaxWalkControl::Continue;
            };

            if candidate.kind() == node.syntax_kind()
                && SyntaxAnchor::from_node(&candidate).full_range() == node.full_range()
            {
                found = true;

                return SyntaxWalkControl::Stop;
            }

            ordinal += 1;

            SyntaxWalkControl::Continue
        });

        assert!(found, "the syntax of declaration {owner:?} contains {node:?}");

        Ok(ordinal)
    }
}

/// Returns the address of code in a declaration of another package. `part` is the code itself or one of its requirements.
pub(in crate::compilation) fn imported_code(
    binding: &CompilationBindingContext<'_>,
    code: &ConstantCode,
    part: InterfaceConstantCode,
) -> Result<ImportedConstantCodeAddress, FactQueryError> {
    let declaration = binding
        .imported_semantic_address(code.owner)
        .map_err(binding_query_error)?
        .expect("code without a source comes from another package");

    Ok(ImportedConstantCodeAddress { declaration, code: part })
}

fn constant_code_poisoned() -> ! {
    panic!("a thread panicked while it held the source of the constant code")
}
