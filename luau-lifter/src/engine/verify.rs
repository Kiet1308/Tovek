//! Independent replay of the source evaluation order. Verification consumes a
//! plan. The materializer accepts only the checked result, tied to this IR.

mod fastcall;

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
}

#[cfg(test)]
pub(super) fn check<'ir, 'code>(
    ir: &'ir FunctionIr<'code>,
    plan: RegionPlan,
) -> Result<Checked<'ir, 'code>, Issue> {
    check_with_imports(ir, plan, false)
}

pub(super) fn check_with_imports<'ir, 'code>(
    ir: &'ir FunctionIr<'code>,
    plan: RegionPlan,
    stable_builtins: bool,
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
    control(ir, &plan)?;
    let mut storage = vec![false; plan.binding_count];
    let mut sources = (0..ir.values.len())
        .map(|v| ValueId(v as u32))
        .collect::<Vec<_>>();
    for (slot, value) in ir.values.iter().enumerate() {
        let needs_binding = match value.definition {
            Definition::Parameter => true,
            Definition::Result(op) => plan.steps[op.index()].action == Action::Bind,
            Definition::Alias(_) => false,
            Definition::Join { .. } => return Err(Pc(0).issue(Refusal::Unsupported("live_join"))),
        };
        if needs_binding != plan.bindings[slot].is_some() {
            return Err(Pc(0).issue(Refusal::Unsafe("missing_binding")));
        }
        if let Some(binding) = plan.bindings[slot] {
            let Some(used) = storage.get_mut(binding.index()) else {
                return Err(Pc(0).issue(Refusal::Unsafe("binding_range")));
            };
            if std::mem::replace(used, true) {
                return Err(Pc(0).issue(Refusal::Unsafe("overlapping_binding")));
            }
        }
    }
    if storage.contains(&false) {
        return Err(Pc(0).issue(Refusal::Unsafe("unassigned_binding")));
    }
    let mut dispatch = None;
    let mut replay = Replay {
        ir,
        plan: &plan,
        seen: vec![false; ir.ops.len()],
        previous: None,
        stable_builtins,
    };
    for (i, op) in ir.ops.iter().enumerate() {
        let id = OpId(i as u32);
        let step = plan.steps[i];
        for index in op.reads.indices() {
            if sources[ir.reads[index].index()] != plan.inputs[index] {
                return Err(op.pc.issue(Refusal::Unsafe("operand_identity")));
            }
        }
        let instruction = ir.instruction(id);
        let code = opcode(instruction);
        let marker = dispatch
            .take_if(|(call, _)| *call == id)
            .map(|(_, marker)| marker);
        if marker != step.fastcall {
            return Err(op.pc.issue(Refusal::Unsafe("builtin_owner")));
        }
        let required = match code {
            LOP_NOP | LOP_PREPVARARGS => Some(Action::Omit),
            LOP_FASTCALL | LOP_FASTCALL1 | LOP_FASTCALL2 | LOP_FASTCALL2K | LOP_FASTCALL3 => {
                dispatch = Some((fastcall::target(ir, &plan, id)?, id));
                Some(Action::Omit)
            }
            LOP_MOVE => {
                sources[op.writes.start as usize] = plan.inputs[op.reads.start as usize];
                Some(Action::Forward)
            }
            LOP_JUMPIF | LOP_JUMPIFNOT => Some(Action::Guard {
                negate: code == LOP_JUMPIF,
            }),
            LOP_RETURN => Some(Action::Return),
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
        } else if !matches!(step.action, Action::Bind | Action::Inline)
            || matches!(
                op.effect,
                Effect::Allocate
                    | Effect::Close(_)
                    | Effect::Control
                    | Effect::FastPath
                    | Effect::Store
                    | Effect::WriteCell(_)
            )
        {
            return Err(op.pc.issue(Refusal::Unsafe("expression_kind")));
        }
        let end = if matches!(code, LOP_NAMECALL | LOP_NAMECALLUDATA) {
            ir.code[op.pc.index() + 2]
        } else {
            instruction
        };
        let (demand, consumes) = match end {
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
            || matches!(demand, Some(Demand::Fixed(_))) && step.action != Action::Bind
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
            Action::Inline => {}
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

fn control(ir: &FunctionIr<'_>, plan: &RegionPlan) -> Result<(), Issue> {
    if plan.terminal_else {
        let Some(index) = ir.blocks.len().checked_sub(2).filter(|i| i % 2 == 1) else {
            return Err(Pc(0).issue(Refusal::Unsafe("else_without_arms")));
        };
        let exit = OpId(ir.blocks[index].ops.end - 1);
        if !matches!(
            ir.instruction(exit),
            Instruction::BC {
                op_code: LOP_RETURN,
                b: 1,
                ..
            }
        ) {
            return Err(ir
                .op(exit)
                .pc
                .issue(Refusal::Unsafe("discarded_arm_results")));
        }
    }
    // A chain of guards with unique terminal arms and a final return. Each
    // arm and continuation has one incoming edge and is printed exactly once.
    for (i, block) in ir.blocks.iter().enumerate() {
        let last = OpId(block.ops.end - 1);
        let pc = ir.op(last).pc;
        if block.incoming.len() != usize::from(i != 0) {
            return Err(pc.issue(Refusal::Unsupported("shared_entry")));
        }
        match (
            plan.steps[last.index()].action,
            ir.successors(BlockId(i as u32)),
        ) {
            (Action::Return, []) if i % 2 == 1 || i + 1 == ir.blocks.len() => {}
            (Action::Guard { .. }, [skip, arm])
                if i % 2 == 0
                    && skip.kind == EdgeKind::Taken
                    && arm.kind == EdgeKind::Fallthrough
                    && skip.target.index() == i + 2
                    && arm.target.index() == i + 1 => {}
            _ => return Err(pc.issue(Refusal::Unsupported("guard_topology"))),
        }
    }
    Ok(())
}

struct Replay<'a, 'code> {
    ir: &'a FunctionIr<'code>,
    plan: &'a RegionPlan,
    seen: Vec<bool>,
    previous: Option<OpId>,
    stable_builtins: bool,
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
        let inputs = self.plan.inputs(op);
        // A confirmed FASTCALL fetches its fallback import *after* its
        // arguments. Recompiling without optimization can fetch it first.
        // Only a known standard path may cross an observable argument.
        let late = self.stable_builtins && !inputs.is_empty()
            && self.plan.steps[id.index()].fastcall.is_some_and(|marker| matches!(
                self.ir.instruction(marker), Instruction::BC { a, .. } if crate::builtins::builtin_paths(a).is_some()
            ));
        let (callee, rest) = inputs.split_at(usize::from(late));
        for &input in rest.iter().chain(callee) {
            match self.ir.value(input).definition {
                Definition::Parameter => {}
                Definition::Result(source) if source < id => {
                    let parent = self.ir.op(source).block;
                    match self.plan.steps[source.index()].action {
                        Action::Inline if parent == op.block => self.visit(source, depth + 1)?,
                        Action::Bind if parent == op.block || parent.index() % 2 == 0 => {}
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
        if op.effect != Effect::Pure {
            if self.previous.is_some_and(|previous| previous >= id) {
                return Err(op.pc.issue(Refusal::Unsafe("effect_order")));
            }
            self.previous = Some(id);
        }
        Ok(())
    }
}
