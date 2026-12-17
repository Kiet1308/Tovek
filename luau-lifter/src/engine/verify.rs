//! Independent replay of the source evaluation order. Verification consumes a
//! plan. The materializer accepts only the checked result, tied to this IR.

mod carried;
mod closures;
mod control;
pub(super) mod fastcall;
mod joins;
mod loops;
mod records;
pub(super) mod returned;

use super::{
    ir::*,
    plan::{Action, RegionPlan},
};
use crate::{instruction::Instruction, op_code::OpCode::*};

pub(super) struct Checked<'ir, 'code> {
    ir: &'ir FunctionIr<'code>,
    plan: RegionPlan,
}

impl<'ir, 'code> Checked<'ir, 'code> {
    pub fn parts(&self) -> (&'ir FunctionIr<'code>, &RegionPlan) {
        (self.ir, &self.plan)
    }

    /// Consuming the checked value revokes the right to emit it.
    pub fn recycle(self, planner: &mut super::plan::Workspace) {
        planner.recycle(self.plan);
    }
}

#[cfg(test)]
pub(super) fn check<'ir, 'code>(
    ir: &'ir FunctionIr<'code>,
    plan: RegionPlan,
) -> Result<Checked<'ir, 'code>, Issue> {
    check_evaluation(ir, plan, Evaluation::default())
}

pub(super) fn check_evaluation<'ir, 'code>(
    ir: &'ir FunctionIr<'code>,
    plan: RegionPlan,
    evaluation: Evaluation<'_>,
) -> Result<Checked<'ir, 'code>, Issue> {
    check_in(ir, plan, evaluation, &mut Workspace::default())
}

/// The replay derives its own source and storage maps. No memory is
/// shared with the builder's version map or the planner's use counts.
#[derive(Default)]
pub(super) struct Workspace {
    storage: Vec<Option<ValueId>>,
    sources: Vec<ValueId>,
    seen: Vec<bool>,
}

pub(super) fn check_in<'ir, 'code>(
    ir: &'ir FunctionIr<'code>,
    plan: RegionPlan,
    evaluation: Evaluation<'_>,
    scratch: &mut Workspace,
) -> Result<Checked<'ir, 'code>, Issue> {
    let result = replay(ir, plan, evaluation, scratch);
    super::scratch::empty(&mut scratch.storage);
    super::scratch::empty(&mut scratch.sources);
    super::scratch::empty(&mut scratch.seen);
    result
}

fn replay<'ir, 'code>(
    ir: &'ir FunctionIr<'code>,
    plan: RegionPlan,
    evaluation: Evaluation<'_>,
    scratch: &mut Workspace,
) -> Result<Checked<'ir, 'code>, Issue> {
    if ir.proto != plan.proto
        || plan.steps.len() != ir.ops.len()
        || plan.inputs.len() != ir.reads.len()
        || plan.bindings.len() != ir.values.len()
    {
        return Err(Pc(0).issue(Refusal::Unsafe("plan_identity")));
    }
    if plan.binding_count > 160 {
        return Err(Pc(0).issue(Refusal::Budget("bindings")));
    }
    let scopes = control::check(ir, &plan)?;
    carried::check(ir, &plan, &scopes)?;
    closures::lifetimes(ir, &plan)?;
    let mut merged = 0usize;
    let storage = &mut scratch.storage;
    storage.resize(plan.binding_count, None);
    let sources = &mut scratch.sources;
    sources.extend((0..ir.values.len()).map(|v| ValueId(v as u32)));
    for (slot, value) in ir.values.iter().enumerate() {
        if carried::owner(&plan, ValueId(slot as u32), value.definition) {
            continue;
        }
        let needs_binding = match value.definition {
            Definition::Parameter => {
                if plan.bindings[slot] != Some(BindingId(slot as u32)) {
                    return Err(Pc(0).issue(Refusal::Unsafe("parameter_order")));
                }
                true
            }
            Definition::Result(op) if let Action::Update(old) = plan.steps[op.index()].action => {
                if ir.op(op).writes.len() != 1
                    || old.index() >= slot
                    || (ir.op(op).block != BlockId(0)
                        && (ir.value(old).definition != Definition::Parameter
                            || value.reg != ir.value(old).reg
                            || !ir.closures.is_empty()))
                    || (!ir.closures.is_empty()
                        && (ir.value(old).uses != 0 || ir.value(old).reg != value.reg))
                    || plan.bindings[old.index()].is_none()
                    || plan.bindings[old.index()] != plan.bindings[slot]
                {
                    return Err(ir.op(op).pc.issue(Refusal::Unsafe("binding_update")));
                }
                continue;
            }
            Definition::Result(op) => matches!(
                plan.steps[op.index()].action,
                Action::Bind | Action::For { .. }
            ),
            Definition::Alias(_) => false,
            Definition::Join { block, inputs } => {
                merged += 1;
                if !joins::binding(ir, &plan, &scopes, ValueId(slot as u32), block, inputs)? {
                    continue;
                }
                true
            }
        };
        if needs_binding != plan.bindings[slot].is_some() {
            return Err(Pc(0).issue(Refusal::Unsafe("missing_binding")));
        }
        if let Some(binding) = plan.bindings[slot] {
            let Some(used) = storage.get_mut(binding.index()) else {
                return Err(Pc(0).issue(Refusal::Unsafe("binding_range")));
            };
            if used.replace(ValueId(slot as u32)).is_some() {
                return Err(Pc(0).issue(Refusal::Unsafe("overlapping_binding")));
            }
        }
    }
    if merged != plan.merges.len() {
        return Err(Pc(0).issue(Refusal::Unsafe("unowned_join")));
    }
    if storage.contains(&None) {
        return Err(Pc(0).issue(Refusal::Unsafe("unassigned_binding")));
    }
    let mut dispatch = None;
    scratch.seen.resize(ir.ops.len(), false);
    let mut replay = Replay {
        ir,
        plan: &plan,
        seen: &mut scratch.seen,
        previous: None,
        evaluation,
        scopes,
        storage,
    };
    for (i, op) in ir.ops.iter().enumerate() {
        let id = OpId(i as u32);
        let step = plan.steps[i];
        if !plan.carried.is_empty() && ir.blocks[op.block.index()].ops.start == id.0 {
            carried::enter(ir, &plan, &mut replay.storage, op.block)?;
        }
        if step.action == Action::Carry && !plan.carried.iter().any(|r| r.update == id) {
            return Err(op.pc.issue(Refusal::Unsafe("orphan_loop_update")));
        }
        if matches!(step.action, Action::DeclareJoin(_) | Action::StoreJoin(_)) {
            joins::site(ir, &plan, id, step.action)?;
        }
        for index in op.reads.indices() {
            if sources[ir.reads[index].index()] != plan.inputs[index] {
                return Err(op.pc.issue(Refusal::Unsafe("operand_identity")));
            }
        }
        let instruction = ir.instruction(id);
        let code = opcode(instruction);
        if step.reversed_relation
            && (op.reads.len() != 2
                || !matches!(
                    code,
                    LOP_JUMPIFLT | LOP_JUMPIFLE | LOP_JUMPIFNOTLT | LOP_JUMPIFNOTLE
                ))
        {
            return Err(op.pc.issue(Refusal::Unsafe("relation_operands")));
        }
        let marker = dispatch
            .take_if(|(call, _)| *call == id)
            .map(|(_, marker)| marker);
        if marker != step.fastcall {
            return Err(op.pc.issue(Refusal::Unsafe("builtin_owner")));
        }
        let required = match code {
            LOP_FORNPREP | LOP_FORGPREP | LOP_FORGPREP_NEXT | LOP_FORGPREP_INEXT
                if matches!(step.action, Action::For { .. }) =>
            {
                Some(step.action)
            }
            LOP_FORNLOOP | LOP_FORGLOOP if matches!(op.form, Form::Advance) => {
                Some(Action::Advance)
            }
            LOP_CALL | LOP_CALLFB | LOP_NAMECALL | LOP_NAMECALLUDATA | LOP_GETVARARGS
                if step.action == Action::Iterator
                    && matches!(
                        plan.steps.get(i + 1).map(|s| s.action),
                        Some(Action::For { packed: true, .. })
                    ) =>
            {
                Some(Action::Iterator)
            }
            LOP_DUPTABLE if let Action::Record(fields) = step.action => {
                records::check(ir, &plan, id, fields)?;
                Some(step.action)
            }
            LOP_NEWTABLE | LOP_DUPTABLE
                if op.writes.len() == 1
                    && matches!(
                        step.action,
                        Action::Inline | Action::Bind | Action::Update(_) | Action::StoreJoin(_)
                    ) =>
            {
                Some(step.action)
            }
            LOP_SETLIST => {
                let Some(&table) = plan.inputs(op).first() else {
                    return Err(op.pc.issue(Refusal::Unsafe("list_receiver")));
                };
                if !matches!(ir.value(table).definition, Definition::Result(writer)
                    if ir.op(writer).block == op.block && matches!(opcode(ir.instruction(writer)), LOP_NEWTABLE | LOP_DUPTABLE))
                    || plan.bindings[table.index()].is_none()
                {
                    return Err(op.pc.issue(Refusal::Unsupported("indirect_list_store")));
                }
                Some(Action::Statement)
            }
            LOP_NEWCLOSURE | LOP_DUPCLOSURE => {
                closures::check(ir, &plan, id)?;
                Some(step.action)
            }
            _ if let Form::Boolean(comparison) = op.form => {
                control::comparison(ir, id, comparison)?;
                None
            }
            LOP_JUMP | LOP_JUMPX
                if matches!(step.action, Action::Transfer { negate: None, .. }) =>
            {
                Some(step.action)
            }
            LOP_NOP | LOP_PREPVARARGS | LOP_JUMP | LOP_JUMPX | LOP_CLOSEUPVALS => {
                Some(Action::Omit)
            }
            LOP_JUMPBACK => Some(Action::Back),
            LOP_FASTCALL | LOP_FASTCALL1 | LOP_FASTCALL2 | LOP_FASTCALL2K | LOP_FASTCALL3 => {
                dispatch = Some((fastcall::target(ir, &plan, id)?, id));
                Some(Action::Omit)
            }
            LOP_LOADNIL if matches!(step.action, Action::DeclareJoin(_)) => Some(step.action),
            LOP_LOADNIL
                if step.action == Action::Omit
                    && op.writes.len() == 1
                    && ir.values[op.writes.start as usize].uses == 0
                    && op.effect == Effect::Pure =>
            {
                // The independent lifetime pass above has also excluded
                // a write into a live, reference-captured frame slot.
                Some(Action::Omit)
            }
            LOP_MOVE
                if matches!(
                    step.action,
                    Action::StoreJoin(_) | Action::Bind | Action::Update(_) | Action::Carry
                ) =>
            {
                None
            }
            LOP_MOVE => {
                sources[op.writes.start as usize] = plan.inputs[op.reads.start as usize];
                Some(Action::Forward)
            }
            LOP_JUMPIF | LOP_JUMPIFNOT | LOP_JUMPIFEQ | LOP_JUMPIFLE | LOP_JUMPIFLT
            | LOP_JUMPIFNOTEQ | LOP_JUMPIFNOTLE | LOP_JUMPIFNOTLT | LOP_JUMPXEQKNIL
            | LOP_JUMPXEQKB | LOP_JUMPXEQKN | LOP_JUMPXEQKS => {
                if !matches!(
                    step.action,
                    Action::Guard { .. }
                        | Action::While { .. }
                        | Action::Transfer {
                            negate: Some(_),
                            ..
                        }
                ) {
                    return Err(op.pc.issue(Refusal::Unsafe("missing_condition")));
                }
                // Both successors and the sign were replayed in control::check.
                Some(step.action)
            }
            LOP_RETURN if step.action == Action::ImplicitReturn => Some(Action::ImplicitReturn),
            LOP_RETURN => Some(Action::Return),
            LOP_SETTABLEKS if step.action == Action::Field => Some(Action::Field),
            LOP_SETUPVAL | LOP_SETGLOBAL | LOP_SETTABLE | LOP_SETTABLEKS | LOP_SETTABLEN
            | LOP_SETUDATAKS => Some(Action::Statement),
            _ if op.effect == Effect::Call && step.demand == Some(Demand::Discard) => {
                Some(Action::Statement)
            }
            _ => None,
        };
        if let Some(expected) = required {
            if step.action != expected {
                return Err(op.pc.issue(Refusal::Unsafe("statement_kind")));
            }
        } else if !matches!(
            step.action,
            Action::Bind
                | Action::Inline
                | Action::Update(_)
                | Action::StoreJoin(_)
                | Action::Carry
        ) || matches!(
            op.effect,
            Effect::Allocate
                | Effect::Close(_)
                | Effect::Control
                | Effect::FastPath
                | Effect::Store
                | Effect::WriteCell(_)
        ) {
            return Err(op.pc.issue(Refusal::Unsafe("expression_kind")));
        }
        let end = if matches!(code, LOP_NAMECALL | LOP_NAMECALLUDATA) {
            ir.code[op.pc.index() + 2]
        } else {
            instruction
        };
        let (demand, consumes) = match end {
            Instruction::BC {
                op_code: LOP_SETLIST,
                c,
                ..
            } => (None, c == 0),
            Instruction::BC {
                op_code: LOP_CALL | LOP_CALLFB,
                b,
                c,
                ..
            } => (Some(Demand::decode(c)), b == 0),
            Instruction::BC {
                op_code: LOP_GETVARARGS,
                b,
                ..
            } => (Some(Demand::decode(b)), false),
            Instruction::BC {
                op_code: LOP_RETURN,
                b,
                ..
            } => (None, b == 0),
            _ => (None, false),
        };
        if demand != step.demand
            || consumes != step.tail.is_some()
            || step.tail != op.consumes
            || matches!(demand, Some(Demand::Fixed(_)))
                && !matches!(step.action, Action::Bind | Action::Iterator)
            || step.action == Action::Iterator && demand != Some(Demand::Fixed(3))
            || demand == Some(Demand::Open) && step.action != Action::Inline
        {
            return Err(op.pc.issue(Refusal::Unsafe("result_adjustment")));
        }
        if let Some(pack) = step.tail {
            let source = &ir.packs[pack.index()];
            if source.demand != Demand::Open
                || source.open_consumer != Some(id)
                || ir.op(source.producer).block != op.block
                || source.producer >= id
            {
                return Err(op.pc.issue(Refusal::Unsafe("pack_owner")));
            }
        }
        match step.action {
            Action::Omit | Action::Forward => replay.seen[i] = true,
            Action::Inline | Action::Iterator | Action::Field | Action::Record(_) => {}
            _ => replay.visit(id, 0)?,
        }
    }
    if let Some(missing) = replay.seen.iter().position(|&seen| !seen) {
        return Err(ir.ops[missing]
            .pc
            .issue(Refusal::Unsafe("missing_evaluation")));
    }
    Ok(Checked { ir, plan })
}

struct Replay<'a, 'code> {
    ir: &'a FunctionIr<'code>,
    plan: &'a RegionPlan,
    seen: &'a mut [bool],
    previous: Option<OpId>,
    evaluation: Evaluation<'a>,
    scopes: control::Scopes,
    storage: &'a mut [Option<ValueId>],
}

impl Replay<'_, '_> {
    /// Visit each expression exactly once in the order the source evaluates
    /// its children. No optimization may cross a call, lookup, dynamic
    /// operation, mutable read or allocation without independent evidence.
    fn visit(&mut self, id: OpId, depth: usize) -> Result<(), Issue> {
        let op = self.ir.op(id);
        if depth > 48 {
            return Err(op.pc.issue(Refusal::Budget("expression_depth")));
        }
        if std::mem::replace(&mut self.seen[id.index()], true) {
            return Err(op.pc.issue(Refusal::Unsafe("duplicate_evaluation")));
        }
        let inputs = if matches!(
            self.plan.steps[id.index()].action,
            Action::For { packed: true, .. }
        ) {
            // loops::check proved all three results come from this
            // single evaluation in the same block.
            self.visit(OpId(id.0 - 1), depth + 1)?;
            &[][..]
        } else if self.plan.steps[id.index()].action == Action::Field {
            // The already allocated receiver was proved by records::check.
            // Evaluate the value at the field's exact position.
            &self.plan.inputs(op)[1..]
        } else {
            self.plan.inputs(op)
        };
        // A confirmed FASTCALL fetches its fallback import *after* its
        // arguments, and only for a call the source writes on that path:
        // compiled again, `math.abs(f())` fetches it there again.
        // Only a known standard path may cross an observable argument.
        let late = !inputs.is_empty()
            && self.plan.steps[id.index()].fastcall.is_some_and(|marker| matches!(
                self.ir.instruction(marker), Instruction::BC { a, .. } if crate::builtins::builtin_paths(a).is_some()
            ));
        // A greater-than comparison spells the second VM operand first.
        let reverse = self.plan.steps[id.index()].reversed_relation;
        let (last, rest) = inputs.split_at(usize::from(late || reverse));
        for &input in rest.iter().chain(last) {
            // Check deferred expressions at the time the source reads
            // them. A MOVE may still refer to an earlier parameter value.
            if let Some(binding) = self.plan.bindings[input.index()]
                && self.storage[binding.index()] != Some(input)
            {
                return Err(op.pc.issue(Refusal::Unsafe("overwritten_input")));
            }
            match self.ir.value(input).definition {
                Definition::Parameter => {}
                Definition::Join { block, .. } if self.scopes.visible(block, op.block) => {}
                Definition::Result(source) if source < id => {
                    let parent = self.ir.op(source).block;
                    match self.plan.steps[source.index()].action {
                        Action::Inline | Action::Record(_) if parent == op.block => {
                            self.visit(source, depth + 1)?
                        }
                        Action::Inline
                            if self.scopes.visible(parent, op.block)
                                && opcode(self.ir.instruction(id)) == LOP_SETTABLE
                                && self.plan.inputs(op).get(1) == Some(&input)
                                && self.ir.value(input).uses == 1
                                && opcode(self.ir.instruction(source)) == LOP_LOADK
                                && self.ir.op(source).effect == Effect::Pure =>
                        {
                            self.visit(source, depth + 1)?
                        }
                        Action::For { step, .. } if parent < op.block && op.block < step => {}
                        Action::Bind | Action::Update(_) | Action::Carry
                            if self.scopes.visible(parent, op.block) => {}
                        _ => return Err(op.pc.issue(Refusal::Unsafe("binding_scope"))),
                    }
                }
                _ => return Err(op.pc.issue(Refusal::Unsafe("definition_order"))),
            }
        }
        if let Some(tail) = self.plan.steps[id.index()].tail {
            let producer = self.ir.packs[tail.index()].producer;
            self.visit(producer, depth + 1)?;
        }
        if let Action::Update(old) = self.plan.steps[id.index()].action {
            let binding = self.plan.bindings[old.index()]
                .ok_or_else(|| op.pc.issue(Refusal::Unsafe("unbound_update")))?;
            if self.storage[binding.index()].replace(ValueId(op.writes.start)) != Some(old) {
                return Err(op.pc.issue(Refusal::Unsafe("stale_update")));
            }
        }
        if let Action::StoreJoin(output) = self.plan.steps[id.index()].action
            && let Some(initial) = self.plan.merge(output).and_then(|m| m.initial)
        {
            let binding = self.plan.bindings[initial.index()]
                .ok_or_else(|| op.pc.issue(Refusal::Unsafe("unbound_join")))?;
            if self.storage[binding.index()].replace(output) != Some(initial) {
                return Err(op.pc.issue(Refusal::Unsafe("stale_join")));
            }
        }
        if matches!(
            self.plan.steps[id.index()].action,
            Action::For { .. } | Action::Advance | Action::Carry | Action::Back
        ) {
            carried::transition(self.ir, self.plan, &mut self.storage, id)?;
        }
        if self.evaluation.ordered(op.effect) {
            if self.previous.is_some_and(|previous| previous >= id) {
                return Err(op.pc.issue(Refusal::Unsafe("effect_order")));
            }
            self.previous = Some(id);
        }
        if let Action::Record(fields) = self.plan.steps[id.index()].action {
            for field in 1..=fields.count_ones() {
                self.visit(OpId(id.0 + 2 * field), depth + 1)?;
            }
        }
        Ok(())
    }
}
