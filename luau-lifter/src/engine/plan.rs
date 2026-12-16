//! A region plan refers to immutable SSA operations. No syntax is built
//! until its ordering, result demands and bindings have been checked.

use super::ir::*;
use crate::op_code::OpCode::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Action {
    Omit,
    Forward,
    Inline,
    Bind,
    Statement,
    Guard { negate: bool },
    Return,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Step {
    pub action: Action,
    /// A FASTCALL and its fallback are one source call.
    pub fastcall: Option<OpId>,
    pub tail: Option<PackId>,
    pub demand: Option<Demand>,
    pub declared: bool,
}

#[derive(Debug)]
pub(super) struct RegionPlan {
    pub proto: ProtoId,
    pub steps: Vec<Step>,
    /// One canonical source per read. A MOVE no longer needs storage.
    pub inputs: Vec<ValueId>,
    pub bindings: Vec<Option<BindingId>>,
    pub binding_count: usize,
    /// The final two arms both leave the function. A zero-result return
    /// folded from the arm's outgoing jump can be expressed by an else.
    pub terminal_else: bool,
}

impl RegionPlan {
    pub fn inputs(&self, op: &Op) -> &[ValueId] {
        &self.inputs[op.reads.indices()]
    }

    fn bind(&mut self, op: &Op, id: OpId) {
        self.steps[id.index()].action = Action::Bind;
        self.bindings[op.writes.start as usize] = Some(BindingId(self.binding_count as u32));
        self.binding_count += 1;
    }

    /// Recover a declaration on a line of its own. A multiline argument
    /// preceding its call can have a *later* line; keep that inline.
    pub fn preserve_layout(&mut self, ir: &FunctionIr<'_>, lines: &[Option<u32>]) {
        if lines.is_empty() {
            return;
        }
        let line = |op: &Op| {
            lines
                .get(op.pc.index())
                .copied()
                .flatten()
                .filter(|&n| n > 0)
        };
        for (i, op) in ir.ops.iter().enumerate() {
            if self.steps[i].action == Action::Forward {
                continue;
            }
            let Some(use_line) = line(op) else { continue };
            for index in op.reads.indices() {
                let value = self.inputs[index];
                let Definition::Result(id) = ir.value(value).definition else {
                    continue;
                };
                let producer = ir.op(id);
                if self.steps[id.index()].action == Action::Inline
                    && matches!(
                        opcode(ir.instruction(id)),
                        LOP_CALL
                            | LOP_CALLFB
                            | LOP_NAMECALL
                            | LOP_NAMECALLUDATA
                            | LOP_GETTABLE
                            | LOP_GETTABLEKS
                            | LOP_GETUDATAKS
                            | LOP_GETTABLEN
                    )
                    && line(producer).is_some_and(|n| n < use_line)
                {
                    self.bind(producer, id);
                    self.steps[id.index()].declared = true;
                }
            }
        }
        if ir.blocks.len() >= 3 && ir.blocks.len() % 2 == 1 {
            let arm = &ir.blocks[ir.blocks.len() - 2];
            let last = OpId(arm.ops.end - 1);
            let ret = ir.op(last);
            self.terminal_else = arm.ops.len() >= 2
                && matches!(
                    ir.instruction(last),
                    crate::instruction::Instruction::BC {
                        op_code: LOP_RETURN,
                        b: 1,
                        ..
                    }
                )
                && line(ret).is_some_and(|n| line(ir.op(OpId(last.0 - 1))) == Some(n));
        }
    }
}

/// A terminal guard consumes the following block. All other statements
/// remain in bytecode order. The verifier will check the actual edge labels.
pub(super) fn propose(ir: &FunctionIr<'_>) -> Result<RegionPlan, Issue> {
    let mut bindings = vec![None; ir.values.len()];
    let mut binding_count = 0usize;
    let mut origin = Vec::with_capacity(ir.values.len());
    for (i, value) in ir.values.iter().enumerate() {
        match value.definition {
            Definition::Parameter => {
                bindings[i] = Some(BindingId(binding_count as u32));
                binding_count += 1;
            }
            Definition::Join { block, .. } => {
                let pc = ir.ops[ir.blocks[block.index()].ops.start as usize].pc;
                return Err(pc.issue(Refusal::Unsupported("nontrivial_join")));
            }
            _ => {}
        }
        origin.push(ValueId(i as u32));
    }
    let mut inputs = Vec::with_capacity(ir.reads.len());
    let mut uses = vec![(0usize, BlockId(0)); ir.values.len()];
    for (i, op) in ir.ops.iter().enumerate() {
        let copied = opcode(ir.instruction(OpId(i as u32))) == LOP_MOVE;
        for value in &ir.reads[op.reads.indices()] {
            let source = origin[value.index()];
            inputs.push(source);
            if copied {
                origin[op.writes.start as usize] = source;
            } else {
                let (count, block) = &mut uses[source.index()];
                *count += 1;
                *block = op.block;
            }
        }
    }
    let mut steps = Vec::with_capacity(ir.ops.len());
    let mut marker = None;
    for (i, op) in ir.ops.iter().enumerate() {
        let code = opcode(ir.instruction(OpId(i as u32)));
        let demand = op.produces.map(|id| ir.packs[id.index()].demand);
        let action = match code {
            LOP_NOP | LOP_PREPVARARGS => Action::Omit,
            LOP_FASTCALL | LOP_FASTCALL1 | LOP_FASTCALL2 | LOP_FASTCALL2K | LOP_FASTCALL3 => {
                marker = Some(OpId(i as u32));
                Action::Omit
            }
            LOP_MOVE => Action::Forward,
            LOP_RETURN => Action::Return,
            LOP_JUMPIFNOT | LOP_JUMPIF => Action::Guard {
                negate: code == LOP_JUMPIF,
            },
            LOP_SETUPVAL | LOP_SETGLOBAL | LOP_SETTABLE | LOP_SETTABLEKS | LOP_SETTABLEN
            | LOP_SETUDATAKS => Action::Statement,
            LOP_CALL | LOP_CALLFB | LOP_NAMECALL | LOP_NAMECALLUDATA
                if demand == Some(Demand::Discard) =>
            {
                Action::Statement
            }
            LOP_LOADN | LOP_LOADNIL | LOP_LOADB | LOP_LOADK | LOP_LOADKX | LOP_GETGLOBAL
            | LOP_GETIMPORT | LOP_GETUPVAL | LOP_GETTABLE | LOP_GETTABLEKS | LOP_GETTABLEN
            | LOP_ADD | LOP_SUB | LOP_MUL | LOP_DIV | LOP_MOD | LOP_IDIV | LOP_POW | LOP_ADDK
            | LOP_SUBK | LOP_MULK | LOP_DIVK | LOP_MODK | LOP_IDIVK | LOP_POWK | LOP_SUBRK
            | LOP_DIVRK | LOP_NOT | LOP_MINUS | LOP_LENGTH | LOP_CALL | LOP_CALLFB
            | LOP_NAMECALL | LOP_NAMECALLUDATA | LOP_GETUDATAKS | LOP_GETVARARGS | LOP_CONCAT => {
                if demand == Some(Demand::Open) {
                    Action::Inline
                } else if op.writes.len() == 0 {
                    return Err(op.pc.issue(Refusal::Unsupported("empty_definition")));
                } else if op.writes.len() == 1 && uses[op.writes.start as usize] == (1, op.block) {
                    Action::Inline
                } else {
                    for slot in op.writes.indices() {
                        if uses[slot].0 == 0 && op.writes.len() == 1 {
                            return Err(op.pc.issue(Refusal::Unsupported("unused_expression")));
                        }
                        bindings[slot] = Some(BindingId(binding_count as u32));
                        binding_count += 1;
                    }
                    Action::Bind
                }
            }
            _ => return Err(op.pc.issue(Refusal::Unsupported("general_operation"))),
        };
        steps.push(Step {
            action,
            fastcall: if matches!(code, LOP_CALL | LOP_CALLFB) {
                marker.take()
            } else {
                None
            },
            demand,
            tail: op.consumes,
            declared: false,
        });
    }
    Ok(RegionPlan {
        proto: ir.proto,
        steps,
        inputs,
        bindings,
        binding_count,
        terminal_else: false,
    })
}
