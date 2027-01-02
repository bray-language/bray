use std::collections::BTreeMap;
use std::collections::btree_map::Entry;

use bray_ir::{
    AwaitedMerge, MirCall, MirCallTarget, MirInlineParameters, MirOperand, MirOperationId, MirRuntimeReference,
    MirUnit, MirUnitKey, MirUnitKind, inline_call, merge_awaited_calls, prune_cleanup,
};
use bray_mir_construction::MirConstructionCapability;
use bray_runtime_interface::RuntimeAbiRole;
use bray_symbols::{CallableAbi, TypeId};

use super::eligibility::InlineBody;
use super::sites::{CallSite, awaited_sites, call_sites, can_return_without, has_loop};
use crate::realization::{InlineSitePolicy, InliningContext, simplify_concrete_mir};

/// The work that one awaited call may add to a body, and that all other calls together may add.
///
/// A call that stays only costs more. Awaited calls don't share their room, because an await that stays needs more code
/// than most small functions, and a frame that awaits many functions then runs none of them slower than the others.
const MAX_INLINE_WORK: usize = 192;

/// How many calls deep a body takes in other bodies. A deeper call stays, which only costs more.
///
/// In 26 programs for texts, collections, files and tasks, a limit of 8 gave code of the same size and speed. A limit
/// of 2 made some programs up to 6 % larger.
const MAX_INLINE_DEPTH: usize = 4;

/// The most work of a callee that becomes part of a small function even where that usually returns without it.
///
/// This only chooses where the work of the callee is. In 41 programs for texts, numbers, collections and tasks, limits
/// of 24 and 48 gave code that is equally fast.
const MAX_DETOUR_WORK: usize = 48;

/// A body that takes in the bodies of functions that it calls.
struct Caller<'instance, C: InliningContext> {
    instance: &'instance C::Instance,
    body: MirUnit,
    /// The functions that stay out of this body to keep it small. They also stay out of each function that takes it in.
    kept_out: Vec<C::InstanceKey>,
}

/// What happens to a call.
enum CallPlan<C: InliningContext> {
    /// The call stays.
    Stays,
    /// The call stays to keep its caller small.
    KeptOut(C::InstanceKey),
    /// The body of the callee can take the place of the call.
    Expands(Box<Expansion<C>>),
}

/// A callee that can take the place of a call.
struct Expansion<C: InliningContext> {
    callee: C::Instance,
    /// The body with the calls in it expanded.
    body: MirUnit,
    /// The functions that stay out of the body.
    kept_out: Vec<C::InstanceKey>,
    /// The work that is left for the caller when it takes the body.
    left: usize,
}

/// Inlines eligible direct calls into one concrete instance body within a bounded work budget.
///
/// The caller decides from its code generation options whether inlining applies at all and passes
/// the basic realization of the owner's body. Returns `None` when no call was expanded.
pub fn inline_concrete_mir<C: InliningContext>(
    context: &C,
    owner: &C::Instance,
    base: &MirUnit,
    policy: InlineSitePolicy,
) -> Result<Option<MirUnit>, C::Error> {
    if !matches!(base.key(), MirUnitKey::Bound(_) | MirUnitKey::ImportedExecutable(_)) {
        return Ok(None);
    }

    let expands = match base.kind() {
        MirUnitKind::Synchronous => context.has_panic_report_context(owner)?,
        // A frame publishes its reports.
        MirUnitKind::ProtectedAsyncFrame(_) => true,
        MirUnitKind::ExecutableHost(_) => false,
    };

    if !expands {
        return Ok(None);
    }

    let inliner = Inliner { context, policy };
    let mut stack = vec![context.instance_key(owner)];
    let mut remaining = MAX_INLINE_WORK;

    // MIR bodies own Arc-backed tables. The cached base remains immutable while expansion replaces this handle.
    let caller = Caller {
        instance: owner,
        body: base.clone(),
        kept_out: Vec::new(),
    };

    let (caller, merges) = inliner.merge_awaited(caller, &mut stack)?;

    let (caller, expands) = inliner.expand_calls(caller, &mut stack, 0, &mut remaining)?;

    Ok((merges || expands).then_some(caller.body))
}

/// Returns the runtime function that a body leaves a panic to.
fn panic_propagation(body: &MirUnit) -> MirRuntimeReference {
    MirRuntimeReference::new(RuntimeAbiRole::PanicPropagation, body.target().runtime_abi())
}

pub(super) struct Inliner<'context, C> {
    pub(super) context: &'context C,
    policy: InlineSitePolicy,
}

impl<C: InliningContext> Inliner<'_, C> {
    /// Puts the bodies of small functions where a body calls them, and returns whether any call was replaced.
    fn expand_calls<'instance>(
        &self,
        mut caller: Caller<'instance, C>,
        stack: &mut Vec<C::InstanceKey>,
        depth: usize,
        remaining: &mut usize,
    ) -> Result<(Caller<'instance, C>, bool), C::Error> {
        let mut changed = false;
        let mut caller_types = BTreeMap::new();

        if depth >= MAX_INLINE_DEPTH || *remaining == 0 {
            return Ok((caller, false));
        }

        // Finding loops takes time that grows with the body, and another body is the only way to get a new one.
        let mut loops = has_loop(&caller.body);

        while *remaining > 0 {
            let mut replacement = None;

            for site in call_sites(&caller.body, loops) {
                self.context.check_cancelled()?;

                let available = (*remaining).min(MAX_INLINE_WORK);

                let expansion = match self.plan_call(&caller, site, stack, depth, available)? {
                    CallPlan::Stays => continue,
                    CallPlan::KeptOut(callee) => {
                        caller.kept_out.push(callee);

                        continue;
                    }
                    CallPlan::Expands(expansion) => expansion,
                };

                let body = &caller.body;

                self.add_argument_types(caller.instance, body, site.call, &mut caller_types)?;

                let Some(spliced) =
                    self.splice(body, site.operation, &expansion.callee, &expansion.body, &caller_types)?
                else {
                    continue;
                };

                let inserted = spliced
                    .operations()
                    .len()
                    .saturating_sub(body.operations().len())
                    .max(spliced.blocks().len().saturating_sub(body.blocks().len()));

                let extra = inserted.saturating_sub(available - expansion.left);

                if extra > expansion.left {
                    continue;
                }

                loops |= has_loop(&expansion.body);
                caller.kept_out.extend(expansion.kept_out);
                replacement = Some((spliced, *remaining - available + expansion.left - extra));
                break;
            }

            let Some((spliced, next_remaining)) = replacement else {
                break;
            };

            caller.body = spliced;
            *remaining = next_remaining;
            changed = true;
        }

        if changed {
            // A report of an inlined call that its body never leaves takes the caller's route for it along.
            caller.body = prune_cleanup(MirConstructionCapability::obtain(), caller.body, None)?;
        }

        Ok((caller, changed))
    }

    /// Puts the bodies of small awaited functions into the frame that awaits them, and returns whether any await went.
    fn merge_awaited<'instance>(
        &self,
        mut caller: Caller<'instance, C>,
        stack: &mut Vec<C::InstanceKey>,
    ) -> Result<(Caller<'instance, C>, bool), C::Error> {
        let mut caller_types = BTreeMap::new();
        let mut callees = Vec::new();

        for site in awaited_sites(&caller.body) {
            self.context.check_cancelled()?;

            let CallPlan::Expands(expansion) = self.plan_call(&caller, site, stack, 0, MAX_INLINE_WORK)? else {
                continue;
            };

            let Expansion { callee, body, kept_out, .. } = *expansion;

            let work = body.operations().len().max(body.blocks().len()) + site.call.arguments().len();

            if work > MAX_INLINE_WORK {
                continue;
            }

            let Some(types) = self.frame_body_types(&callee, &body)? else {
                continue;
            };

            let callables = self.context.concrete_callables(&callee, &body)?;

            self.add_argument_types(caller.instance, &caller.body, site.call, &mut caller_types)?;
            caller.kept_out.extend(kept_out);
            callees.push((site.operation, body, types, callables));
        }

        let merges = callees
            .iter()
            .map(|(creation, callee, concrete_types, callables)| AwaitedMerge {
                creation: *creation,
                callee,
                concrete_types,
                callables,
            })
            .collect::<Vec<_>>();

        let capability = MirConstructionCapability::obtain();
        let propagation = panic_propagation(&caller.body);

        let Some(merged) = merge_awaited_calls(capability, &caller.body, &merges, &caller_types, propagation)? else {
            return Ok((caller, false));
        };

        // A report of a merged call that its body never leaves takes the caller's route for it along.
        caller.body = prune_cleanup(capability, merged, None)?;

        Ok((caller, true))
    }

    /// Decides what happens to a call, and expands the calls in the body of its callee when that can take its place.
    /// `available` is the work that the callee may add to the caller.
    fn plan_call(
        &self,
        caller: &Caller<'_, C>,
        site: CallSite<'_>,
        stack: &mut Vec<C::InstanceKey>,
        depth: usize,
        available: usize,
    ) -> Result<CallPlan<C>, C::Error> {
        let arguments = site.call.arguments();

        if arguments.len().max(1) > available {
            return Ok(CallPlan::Stays);
        }

        if self.policy == InlineSitePolicy::ConstantArguments
            && (arguments.is_empty()
                || arguments.iter().any(|argument| {
                    !matches!(argument.value(), MirOperand::Constant { .. } | MirOperand::Immediate { .. })
                }))
        {
            return Ok(CallPlan::Stays);
        }

        let Some(callee) = self.inline_callee(caller.instance, site.operation, site.call)? else {
            return Ok(CallPlan::Stays);
        };

        let callee_key = self.context.instance_key(&callee);

        if stack.contains(&callee_key) || caller.kept_out.contains(&callee_key) {
            return Ok(CallPlan::Stays);
        }

        let base = self.context.prepared_body(&callee)?;
        let cost = (base.operations().len().max(base.blocks().len()) + arguments.len()).max(1);

        if cost > MAX_DETOUR_WORK && is_detour(&caller.body, site, cost) && !self.borrows_sized_value(&callee, &base)? {
            return Ok(CallPlan::KeptOut(callee_key));
        }

        if cost > available || !self.may_replace_calls(&callee, &base)? {
            return Ok(CallPlan::Stays);
        }

        if matches!(base.kind(), MirUnitKind::Synchronous) && self.loops_over_separate_slices(&callee, &base)? {
            return Ok(CallPlan::Stays);
        }

        let mut left = available - cost;

        stack.push(callee_key);

        let expanded = self.expand_calls(
            Caller {
                instance: &callee,
                body: base,
                kept_out: Vec::new(),
            },
            stack,
            depth + 1,
            &mut left,
        );

        stack.pop();

        let (Caller { body, kept_out, .. }, changed) = expanded?;

        let body = if changed {
            simplify_concrete_mir(self.context, &callee, &body)?
        } else {
            body
        };

        Ok(CallPlan::Expands(Box::new(Expansion { callee, body, kept_out, left })))
    }

    /// Adds the concrete types of the arguments of a call to those that are known for its caller.
    fn add_argument_types(
        &self,
        owner: &C::Instance,
        caller: &MirUnit,
        call: &MirCall,
        types: &mut BTreeMap<TypeId, TypeId>,
    ) -> Result<(), C::Error> {
        for argument in call.arguments() {
            let ty = caller.operand_type(argument.value()).expect("checked call argument");

            if let Entry::Vacant(entry) = types.entry(ty) {
                entry.insert(self.context.concrete_type(owner, ty)?);
            }
        }

        Ok(())
    }

    /// Puts the body of a callee where one operation calls it. Returns `None` when the body does not fit there.
    fn splice(
        &self,
        body: &MirUnit,
        site: MirOperationId,
        callee: &C::Instance,
        expanded: &MirUnit,
        caller_types: &BTreeMap<TypeId, TypeId>,
    ) -> Result<Option<MirUnit>, C::Error> {
        let capability = MirConstructionCapability::obtain();

        if matches!(expanded.kind(), MirUnitKind::ProtectedAsyncFrame(_)) {
            let Some(types) = self.frame_body_types(callee, expanded)? else {
                return Ok(None);
            };

            let callables = self.context.concrete_callables(callee, expanded)?;

            let merge = AwaitedMerge {
                creation: site,
                callee: expanded,
                concrete_types: &types,
                callables: &callables,
            };

            return Ok(merge_awaited_calls(
                capability,
                body,
                &[merge],
                caller_types,
                panic_propagation(body),
            )?);
        }

        let Some(inline_body) = self.inline_body_types(callee, expanded)? else {
            return Ok(None);
        };

        let (concrete_types, callables) = match inline_body {
            InlineBody::Scalar(types) => (types, None),
            InlineBody::Stored(types) => (types, Some(self.context.concrete_callables(callee, expanded)?)),
        };

        let passing = match &callables {
            None => MirInlineParameters::Scalar,
            Some(callables) => MirInlineParameters::Stored { callables },
        };

        Ok(inline_call(
            capability,
            body,
            site,
            expanded,
            &concrete_types,
            caller_types,
            passing,
        )?)
    }

    fn inline_callee(
        &self,
        owner: &C::Instance,
        operation_id: MirOperationId,
        call: &MirCall,
    ) -> Result<Option<C::Instance>, C::Error> {
        if !matches!(call.target(), MirCallTarget::Direct(reference) if reference.abi() == CallableAbi::Bray)
            || call.is_cleanup()
            || call.conversion().is_some()
        {
            return Ok(None);
        }

        let Some(callee) = self.context.direct_callee(owner, operation_id, call)? else {
            return Ok(None);
        };

        if !matches!(
            self.context.instance_template(&callee),
            MirUnitKey::Bound(_) | MirUnitKey::ImportedExecutable(_)
        ) {
            return Ok(None);
        }

        Ok(Some(callee))
    }
}

/// Whether a call makes a small function large although that usually returns without it.
///
/// The functions that call the small one can then no longer take it in, and pay for a call on the short way too. A
/// function with half the work of its callee or more is not small enough to gain from that.
fn is_detour(caller: &MirUnit, site: CallSite<'_>, cost: usize) -> bool {
    caller.operations().len() * 2 <= cost && site.single.is_some_and(|block| can_return_without(caller, block))
}
