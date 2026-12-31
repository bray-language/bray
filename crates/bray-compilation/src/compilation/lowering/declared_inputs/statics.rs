//! The storage outside a body that the results of its calls can lead to.

use std::collections::BTreeMap;

use bray_binder::SymbolQueryProvider;
use bray_bound_tree::BoundUnitKey;
use bray_checker::flow::{DeclaredInputs, OutsideResult, PlacedPath, PlacedStatic, StaticPart, WriteSet};
use bray_ir::{
    MirAsyncOperation, MirOperation, MirOperationId, MirOperationKind, MirPlace, MirProjection, MirProjectionKind,
    MirSourceAnchor, MirStorageId, MirStorageKind, MirUnit,
};
use bray_symbols::{
    AccessPath, AccessPathRoot, CallFacts, GenericSubstitutionId, StaticDeclaredTypeQuery, StaticInstanceKey,
    StaticReferenceSelection, StaticSymbolId, SymbolQueryRequest, TypeData, TypeId,
};

use super::super::borrows::TypeContents;
use super::callable::{Callee, CalleeInputs};
use super::parts::given_type;
use crate::compilation::Compilation;
use crate::compilation::binder::binding_query_error;
use crate::compilation::substitution::empty_substitution;
use crate::fact::{CancellationToken, FactQueryError};

/// The parts of statics that the results of operations can lead to.
type CallStatics = Vec<(MirOperationId, Box<[StaticPart]>)>;

/// The storage that the results of a body's operations can lead to although nothing in the body does.
pub(in crate::compilation::lowering) struct ReachedStorage {
    pub(in crate::compilation::lowering) statics: CallStatics,
    /// The operations whose result can lead to storage outside the program.
    pub(in crate::compilation::lowering) outside: BTreeMap<MirOperationId, OutsideResult>,
}

/// The elements in statics that the clauses of a body and its calls name.
#[derive(Default)]
pub(in crate::compilation::lowering) struct NamedElements {
    /// Those that the body's declaration names.
    pub(in crate::compilation::lowering) own: Box<[PlacedStatic]>,
    /// What each operation can change in those statics.
    pub(in crate::compilation::lowering) changed: Vec<(MirOperationId, Box<[PlacedStatic]>)>,
}

impl Compilation {
    /// Returns what the results of a body's calls can lead to outside the body, as the declarations of the callables and the
    /// bodies of the default values that they run say. The body comes with storage for what it doesn't name itself, for the flow checker only.
    pub(in crate::compilation::lowering) fn with_reached_storage(
        &self,
        mir: &MirUnit,
        callee: &dyn Fn(&MirOperationKind) -> Option<Callee>,
        declared: &CalleeInputs,
        defaults: &BTreeMap<MirOperationId, CallFacts>,
        cancellation: &CancellationToken,
    ) -> Result<(MirUnit, ReachedStorage), FactQueryError> {
        let values = self.semantic_value_store()?;
        let mut places = TypeContents::places_behind();

        let mut body = mir.clone();
        let mut calls = Vec::new();
        let mut outside = BTreeMap::new();
        let mut references = TypeContents::references();

        for (id, operation) in mir.operations_with_ids() {
            let entries = match callee(operation.kind()) {
                Some(callee) => &*declared[&callee].outside,
                None => defaults.get(&id).map_or(&[][..], CallFacts::outside_borrows),
            };

            let is_named = entries.iter().any(|entry| *entry.root() == AccessPathRoot::External);

            let reached = if is_named {
                self.external_result(mir, operation)?
            } else if entries.is_empty() {
                let declared = callee(operation.kind()).map(|callee| &*declared[&callee]);

                self.result_behind_pointers(mir, operation, declared, defaults.get(&id), &mut references)?
            } else {
                None
            };

            if let Some(ty) = reached {
                let source = operation.source().clone();

                let (reaching, storage) =
                    bray_lowering::add_reached_storage(body, source, MirStorageKind::Temporary, ty);

                body = reaching;
                outside.insert(id, OutsideResult { storage, is_named });
            }

            if entries.iter().all(|entry| *entry.root() == AccessPathRoot::External) {
                continue;
            }

            // Code that knows more about the type can find a place for a borrow where this body sees none.
            let is_behind = match operation.result() {
                Some(result) => {
                    let ty = mir.value(result).expect("an operation's result belongs to its body").ty();

                    !values.type_is_concrete(ty) || self.may_contain(ty, &mut places)?
                }
                None => false,
            };

            let mut parts = Vec::with_capacity(entries.len());

            for entry in entries {
                let Some((storage, ty)) =
                    self.named_static(&mut body, Some(operation.source()), entry, cancellation)?
                else {
                    continue;
                };

                let way = self.static_path(entry, ty, 0, &|_| None, cancellation)?.way;
                let part = way.last().map_or(ty, MirProjection::result_type);

                parts.push(StaticPart {
                    place: MirPlace::new(storage, way, part),
                    is_borrowed: entry.borrow().is_some(),
                    is_behind,
                });
            }

            if !parts.is_empty() {
                calls.push((id, parts.into()));
            }
        }

        Ok((body, ReachedStorage { statics: calls, outside }))
    }

    /// Returns the elements in statics that the declaration of a body names, and what the calls of the body can change in
    /// those statics. The body gets storage for what only its calls name.
    pub(in crate::compilation::lowering) fn named_elements(
        &self,
        body: &mut MirUnit,
        key: &BoundUnitKey,
        own: &DeclaredInputs,
        callee: &dyn Fn(&MirOperationKind) -> Option<Callee>,
        declared: &CalleeInputs,
        cancellation: &CancellationToken,
    ) -> Result<NamedElements, FactQueryError> {
        let written = own.writes.as_ref().map_or(&[][..], WriteSet::statics);
        let borrowed = own.outside.iter().filter(|entry| entry.borrow().is_some());

        let entries = borrowed
            .chain(written)
            .filter(|entry| entry.selects_elements())
            .collect::<Vec<_>>();

        if entries.is_empty() {
            return Ok(NamedElements::default());
        }

        let mir = body.clone();
        let mut changed = Vec::new();

        for (id, operation) in mir.operations_with_ids() {
            let Some(called) = callee(operation.kind()).map(|callee| &declared[&callee]) else {
                continue;
            };

            let mut parts = Vec::new();

            for entry in called.writes.as_ref().map_or(&[][..], WriteSet::statics) {
                if !entries.iter().any(|named| named.root() == entry.root()) {
                    continue;
                }

                let input = |position| Some(given_type(&mir, operation, position));
                let source = Some(operation.source());

                parts.extend(self.placed_static(body, source, entry, called.first_parameter, &input, cancellation)?);
            }

            if !parts.is_empty() {
                changed.push((id, parts.into()));
            }
        }

        let types = self.input_types(key, cancellation)?;
        let input = |position| types.get(usize::try_from(position).expect("a position fits")).copied();
        let mut placed = Vec::with_capacity(entries.len());

        for entry in entries {
            // A body without storage for the static does nothing with it.
            placed.extend(self.placed_static(body, None, entry, own.first_parameter, &input, cancellation)?);
        }

        Ok(NamedElements { own: placed.into(), changed })
    }

    /// Returns the part of a static that an entry names, or none when `named_static` finds no storage.
    fn placed_static(
        &self,
        body: &mut MirUnit,
        source: Option<&MirSourceAnchor>,
        entry: &AccessPath,
        first: u32,
        input: &dyn Fn(u32) -> Option<TypeId>,
        cancellation: &CancellationToken,
    ) -> Result<Option<PlacedStatic>, FactQueryError> {
        let Some((storage, ty)) = self.named_static(body, source, entry, cancellation)? else {
            return Ok(None);
        };

        Ok(Some(PlacedStatic {
            storage,
            path: self.static_path(entry, ty, first, input, cancellation)?,
            borrow: entry.borrow(),
        }))
    }

    /// Returns the storage of the static that an entry names, with its type. A body that has none gets one when
    /// there is a `source` for it. A reference to native storage gives a raw pointer to storage outside the program, so such
    /// a static has none.
    fn named_static(
        &self,
        body: &mut MirUnit,
        source: Option<&MirSourceAnchor>,
        entry: &AccessPath,
        cancellation: &CancellationToken,
    ) -> Result<Option<(MirStorageId, TypeId)>, FactQueryError> {
        let AccessPathRoot::Static(declaration, arguments) = *entry.root() else {
            return Ok(None);
        };

        let substitution = self.static_substitution(declaration, arguments)?;

        let Some(ty) = self.owned_static_type(declaration, substitution, cancellation)? else {
            return Ok(None);
        };

        let storage = self.static_storage(body, source, declaration, substitution, ty)?;

        Ok(storage.map(|storage| (storage, ty)))
    }

    /// Returns the type of what an operation results in when code can change what a borrow in the result leads to.
    fn external_result(&self, mir: &MirUnit, operation: &MirOperation) -> Result<Option<TypeId>, FactQueryError> {
        let Some(result) = operation.result() else {
            return Ok(None);
        };

        let ty = mir.value(result).expect("an operation's result belongs to its body").ty();

        Ok(self.may_contain(ty, &mut TypeContents::changing_references())?.then_some(ty))
    }

    /// Returns the type of what an operation results in when the result can lead to storage that code can store a borrow
    /// in, and only raw pointers in the inputs that the declaration names can lead there. Such a pointer may itself come
    /// from outside, so only the flow checker knows.
    fn result_behind_pointers(
        &self,
        mir: &MirUnit,
        operation: &MirOperation,
        declared: Option<&DeclaredInputs>,
        defaults: Option<&CallFacts>,
        references: &mut TypeContents,
    ) -> Result<Option<TypeId>, FactQueryError> {
        let Some(result) = operation.result() else {
            return Ok(None);
        };

        let ty = mir.value(result).expect("an operation's result belongs to its body").ty();

        let inputs = match operation.kind() {
            MirOperationKind::Call(call) | MirOperationKind::Async(MirAsyncOperation::CreateFrame { call, .. }) => call
                .arguments()
                .iter()
                .map(|argument| (call.input_position(argument), argument.value()))
                .collect::<Vec<_>>(),
            MirOperationKind::Memory(memory) if declared.is_some() => (0..).zip(memory.operands()).collect(),
            _ => return Ok(None),
        };

        // The declaration may write the type with a type parameter, but the body knows what it stands for.
        if !self.may_contain(ty, &mut TypeContents::shown_stores())? {
            return Ok(None);
        }

        let mut pointers = TypeContents::raw_pointers();

        // The pointer can also be one that the body of a default value made.
        let mut has_pointer = declared.is_none();

        for (position, input) in inputs {
            let is_kept = match (declared, defaults) {
                (Some(declared), _) => declared.keeps(position),
                (None, Some(facts)) => facts.lends(position) || facts.hands_on(position),
                (None, None) => true,
            };

            if !is_kept {
                continue;
            }

            let input = mir.operand_type(input).expect("an input of a call belongs to its body");

            if self.may_contain(input, references)? {
                return Ok(None);
            }

            has_pointer |= self.may_contain(input, &mut pointers)?;
        }

        Ok(has_pointer.then_some(ty))
    }

    /// Returns whether code can change storage that no input leads to through a result of a type, when the result depends on
    /// what an entry of a `borrows(...)` clause names.
    pub(in crate::compilation) fn changes_outside(
        &self,
        entry: &AccessPath,
        result: TypeId,
        cancellation: &CancellationToken,
    ) -> Result<bool, FactQueryError> {
        let (declaration, arguments) = match *entry.root() {
            AccessPathRoot::Static(declaration, arguments) => (declaration, arguments),
            AccessPathRoot::External => return self.may_contain(result, &mut TypeContents::changing_references()),
            AccessPathRoot::EveryStatic => panic!("only a `writes(...)` clause names every static"),
            AccessPathRoot::Receiver | AccessPathRoot::Parameter(_) => return Ok(false),
        };

        let substitution = self.static_substitution(declaration, arguments)?;

        let Some(ty) = self.owned_static_type(declaration, substitution, cancellation)? else {
            return Ok(false);
        };

        let way = self.static_path(entry, ty, 0, &|_| None, cancellation)?.way;
        let part = way.last().map_or(ty, MirProjection::result_type);

        self.may_contain(part, &mut TypeContents::shared_changes())
    }

    /// Returns the substitution of a static that an entry names with these arguments, or without any.
    fn static_substitution(
        &self,
        declaration: StaticSymbolId,
        arguments: Option<GenericSubstitutionId>,
    ) -> Result<GenericSubstitutionId, FactQueryError> {
        match arguments {
            Some(arguments) => Ok(arguments),
            None => empty_substitution(self.semantic_value_store()?, declaration.into()),
        }
    }

    /// Returns the type of a static whose storage belongs to the program, or none for native storage.
    fn owned_static_type(
        &self,
        declaration: StaticSymbolId,
        substitution: GenericSubstitutionId,
        cancellation: &CancellationToken,
    ) -> Result<Option<TypeId>, FactQueryError> {
        if self.is_native_static(declaration, cancellation)? {
            return Ok(None);
        }

        let declared = self
            .binding_context(cancellation)?
            .resolve_symbol_query(SymbolQueryRequest::<StaticDeclaredTypeQuery>::new(declaration))
            .map_err(binding_query_error)?;

        self.resolve_codegen_type(declared.value(), substitution, cancellation)
            .map(Some)
    }

    /// Returns the storage of a static in a body. A body that has none gets one when there is a `source`
    /// for it.
    fn static_storage(
        &self,
        body: &mut MirUnit,
        source: Option<&MirSourceAnchor>,
        declaration: StaticSymbolId,
        substitution: GenericSubstitutionId,
        ty: TypeId,
    ) -> Result<Option<MirStorageId>, FactQueryError> {
        let own = body.storages_with_ids().find_map(|(id, storage)| {
            matches!(
                storage.kind(),
                MirStorageKind::Static(reference)
                    if reference.template().declaration() == declaration && reference.substitution() == substitution
            )
            .then_some(id)
        });

        let (None, Some(source)) = (own, source) else {
            return Ok(own);
        };

        let target = self.requested_target().profile().identity().clone();
        let instance = StaticInstanceKey::new(declaration, substitution, [], target);

        let reference = if self.semantic_value_store()?.substitution_is_concrete(substitution) {
            StaticReferenceSelection::closed(instance)
        } else {
            StaticReferenceSelection::open(instance)
        };

        let kind = MirStorageKind::Static(reference);

        // Adding a storage makes another unit.
        let (reaching, storage) = bray_lowering::add_reached_storage(body.clone(), source.clone(), kind, ty);

        *body = reaching;

        Ok(Some(storage))
    }

    /// Returns the way from a static of a type to the part that an entry names, where `first` and `input` tell about the
    /// inputs of the callable whose declaration has the entry.
    fn static_path(
        &self,
        entry: &AccessPath,
        ty: TypeId,
        first: u32,
        input: &dyn Fn(u32) -> Option<TypeId>,
        cancellation: &CancellationToken,
    ) -> Result<PlacedPath, FactQueryError> {
        let PlacedPath { way, selected } = self.static_projections(ty, entry.steps(), first, input, cancellation)?;

        // The path of an input starts behind its borrow.
        let through = match self.semantic_value_store()?.type_data(ty) {
            TypeData::Borrow { target, .. } if !entry.steps().is_empty() => {
                Some(MirProjection::new(MirProjectionKind::Dereference, ty, *target))
            }
            _ => None,
        };

        Ok(PlacedPath {
            way: through.into_iter().chain(way).collect(),
            selected,
        })
    }
}
