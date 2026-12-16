//! Reconstruct edges from lexical intervals independently of the planner.
//! Each non-empty interval is entered through its first block. Its last
//! statement must return or transfer to its prescribed continuation.
//! This makes the simple lexical scope test valid even with nested joins.

use super::super::{
    ir::*,
    plan::{Action, RegionPlan, Transfer},
};
use crate::{instruction::Instruction, op_code::OpCode::*};

pub(super) struct Scopes {
    end: Vec<usize>,
}

impl Scopes {
    pub(super) fn visible(&self, definition: BlockId, usage: BlockId) -> bool {
        definition == usage || (definition < usage && usage.index() < self.end[definition.index()])
    }
}

pub(super) fn check(ir: &FunctionIr<'_>, plan: &RegionPlan) -> Result<Scopes, Issue> {
    let size = ir.blocks.len();
    if size == 1 {
        let last = ir.blocks[0].ops.end as usize - 1;
        if plan.steps[last].action != Action::Return || !ir.edges.is_empty() {
            return Err(ir.ops[last].pc.issue(Refusal::Unsafe("function_exit")));
        }
        return Ok(Scopes { end: Vec::new() });
    }
    let mut check = Check {
        ir,
        plan,
        scopes: Scopes { end: vec![0; size] },
    };
    let first = ir.first_block();
    if first != 0 {
        if !matches!(ir.successors(BlockId(0)),[edge] if edge.kind==EdgeKind::Next && edge.target==BlockId(1))
        {
            return Err(Pc(0).issue(Refusal::Unsafe("initial_edge")));
        }
        check.scopes.end[0] = size;
    }
    check.range(first, size, size, 0, None)?;
    Ok(check.scopes)
}

struct Check<'a, 'code> {
    ir: &'a FunctionIr<'code>,
    plan: &'a RegionPlan,
    scopes: Scopes,
}

impl Check<'_, '_> {
    fn range(
        &mut self,
        mut block: usize,
        end: usize,
        exit: usize,
        depth: u8,
        owner: Option<(OpId, BlockId)>,
    ) -> Result<(), Issue> {
        if depth > 32 {
            return Err(Pc(0).issue(Refusal::Budget("arm_depth")));
        }
        while block < end {
            self.scopes.end[block] = end;
            let last = OpId(self.ir.blocks[block].ops.end - 1);
            let pc = self.ir.op(last).pc;
            let bad = || pc.issue(Refusal::Unsupported("branch_topology"));
            let edges = self.ir.successors(BlockId(block as u32));
            let action = self.plan.steps[last.index()].action;
            if let Action::While { negate, latch } = action {
                let done = latch.index() + 1;
                if latch.index() <= block || done > end || (done == end && exit != end) {
                    return Err(bad());
                }
                self.while_loop(last, latch, negate)?;
                self.range(block + 1, done, block, depth + 1, Some((last, latch)))?;
                block = done;
                continue;
            }
            if let Action::For { step, packed } = action {
                if step.index() <= block
                    || step.index() >= end
                    || (step.index() + 1 == end && exit != end)
                {
                    return Err(bad());
                }
                super::loops::check(self.ir, self.plan, last, step, packed)?;
                self.scopes.end[step.index()] = step.index() + 1;
                self.range(
                    block + 1,
                    step.index(),
                    step.index(),
                    depth + 1,
                    Some((last, step)),
                )?;
                block = step.index() + 1;
                continue;
            }
            if let Action::Guard {
                negate,
                split,
                after,
            } = action
            {
                let [skip, arm] = edges else {
                    return Err(bad());
                };
                let split = split.index();
                let after = after.index();
                if !(block + 1 < split && split <= after && after <= end)
                    || skip.kind != EdgeKind::Taken
                    || arm.kind != EdgeKind::Fallthrough
                    || arm.target.index() != block + 1
                {
                    return Err(bad());
                }
                let next = if after == end { exit } else { after };
                if skip.target.index() != if after == split { next } else { split } {
                    return Err(bad());
                }
                if negate != fallthrough_negated(self.ir.instruction(last)).ok_or_else(bad)? {
                    return Err(pc.issue(Refusal::Unsafe("condition_polarity")));
                }
                self.range(block + 1, split, next, depth + 1, owner)?;
                if after != split {
                    self.range(split, after, next, depth + 1, owner)?;
                }
                block = after;
                continue;
            }
            let next = if block + 1 == end { exit } else { block + 1 };
            if let Action::Transfer { kind, negate } = action {
                let (header, step) = owner.ok_or_else(bad)?;
                // A distinct exit would need a separate carried-value proof.
                if self.plan.carried.iter().any(|cycle| cycle.head == header) {
                    return Err(pc.issue(Refusal::Unsupported("loop_exit_transport")));
                }
                let dest = match kind {
                    Transfer::Break => step.index() + 1,
                    Transfer::Continue if self.ir.blocks[step.index()].ops.len() == 1 => {
                        step.index()
                    }
                    _ => return Err(bad()),
                };
                match (negate, edges) {
                    (Some(sign), [taken, fall])
                        if taken.kind == EdgeKind::Taken
                            && taken.target.index() == dest
                            && fall.kind == EdgeKind::Fallthrough
                            && fall.target.index() == next
                            && fallthrough_negated(self.ir.instruction(last)) == Some(!sign) => {}
                    (None, [jump])
                        if jump.kind == EdgeKind::Jump
                            && jump.target.index() == dest
                            && block + 1 == end => {}
                    _ => return Err(pc.issue(Refusal::Unsafe("loop_exit_edge"))),
                }
                block += 1;
                continue;
            }
            match (action, edges) {
                (Action::Back, [edge])
                    if edge.kind == EdgeKind::Jump
                        && block + 1 == end
                        && edge.target.index() == exit
                        && exit < block
                        && matches!(self.plan.steps[(self.ir.blocks[exit].ops.end-1) as usize].action,Action::While{latch,..} if latch.index()==block) =>
                    {}
                (Action::Back, _) => return Err(bad()),
                (Action::Return, []) if block + 1 == end => {}
                (Action::ImplicitReturn, []) if block + 1 == end => {
                    let empty = |id| {
                        matches!(
                            self.ir.instruction(id),
                            Instruction::BC {
                                op_code: LOP_RETURN,
                                b: 1,
                                ..
                            }
                        )
                    };
                    let terminal =
                        exit == self.ir.blocks.len()
                            || self.ir.blocks.get(exit).is_some_and(|next| {
                                next.ops.len() == 1 && empty(OpId(next.ops.start))
                            });
                    if !terminal || !empty(last) {
                        return Err(pc.issue(Refusal::Unsafe("discarded_arm_results")));
                    }
                }
                (_, [edge])
                    if matches!(edge.kind, EdgeKind::Next | EdgeKind::Jump)
                        && edge.target.index() == next => {}
                _ => return Err(bad()),
            }
            block += 1;
        }
        Ok(())
    }

    fn while_loop(&self, test: OpId, latch: BlockId, negate: bool) -> Result<(), Issue> {
        let head = self.ir.op(test);
        let block = &self.ir.blocks[head.block.index()];
        let bad = || head.pc.issue(Refusal::Unsupported("while_protocol"));
        let [enter, back] = block.incoming.as_slice() else {
            return Err(bad());
        };
        let [leave, trip] = self.ir.successors(head.block) else {
            return Err(bad());
        };
        let start = self.ir.edges[enter.index()];
        let tail = self.ir.edges[back.index()];
        let end = OpId(self.ir.blocks[latch.index()].ops.end - 1);
        let Instruction::AD {
            op_code: LOP_JUMPBACK,
            d,
            ..
        } = self.ir.instruction(end)
        else {
            return Err(bad());
        };
        if start.kind != EdgeKind::Next
            || start.source.0 + 1 != head.block.0
            || tail.kind != EdgeKind::Jump
            || tail.source != latch
            || leave.kind != EdgeKind::Taken
            || leave.target.0 != latch.0 + 1
            || trip.kind != EdgeKind::Fallthrough
            || trip.target.0 != head.block.0 + 1
            || self.plan.steps[end.index()].action != Action::Back
            || (self.ir.op(end).pc.index() + 1).checked_add_signed(d as isize)
                != Some(self.ir.ops[block.ops.start as usize].pc.index())
            || fallthrough_negated(self.ir.instruction(test)) != Some(negate)
        {
            return Err(bad());
        }
        // A definition printed before a while condition executes only
        // once. Require the entire header to live inside its predicate.
        for i in block.ops.start as usize..test.index() {
            let step = self.plan.steps[i];
            if !matches!(step.action, Action::Inline | Action::Forward)
                && !(step.action == Action::Omit
                    && matches!(self.ir.ops[i].effect, Effect::FastPath | Effect::Pure))
            {
                return Err(bad());
            }
        }
        Ok(())
    }
}

/// Fallthrough is the complement of the encoded jump. A negated
/// relational operation is *not* the inverse comparison (NaN, metamethods).
fn fallthrough_negated(instruction: Instruction) -> Option<bool> {
    let Instruction::AD { op_code, aux, .. } = instruction else {
        return None;
    };
    Some(match op_code {
        LOP_JUMPIFNOT | LOP_JUMPIFNOTEQ | LOP_JUMPIFNOTLE | LOP_JUMPIFNOTLT => false,
        LOP_JUMPIF | LOP_JUMPIFEQ | LOP_JUMPIFLE | LOP_JUMPIFLT => true,
        LOP_JUMPXEQKNIL | LOP_JUMPXEQKB | LOP_JUMPXEQKN | LOP_JUMPXEQKS => aux & 0x8000_0000 == 0,
        _ => return None,
    })
}

/// Rebuild the boolean loaded on each edge. The front end has already
/// checked that neither load has an external entry.
pub(super) fn comparison(ir: &FunctionIr<'_>, id: OpId, test: Comparison) -> Result<(), Issue> {
    let op = ir.op(id);
    let bad = || op.pc.issue(Refusal::Unsafe("comparison_result"));
    let pc = op.pc.index();
    let negate = fallthrough_negated(ir.instruction(id)).ok_or_else(bad)?;
    let Instruction::AD { d, .. } = ir.instruction(id) else {
        return Err(bad());
    };
    if op.end.index() != pc + 4
        || (pc + 1).checked_add_signed(d as isize) != Some(pc + 3)
        || op.writes.len() != 1
        || ir.values[op.writes.start as usize].reg != test.result
    {
        return Err(bad());
    }
    for (at, jump_taken) in [(pc + 2, false), (pc + 3, true)] {
        let Instruction::BC {
            op_code: LOP_LOADB,
            a,
            b,
            c,
            ..
        } = ir.code[at]
        else {
            return Err(bad());
        };
        let condition = jump_taken == negate;
        if ir.by_pc[at] != id
            || Reg(a) != test.result
            || at + 1 + usize::from(c) != op.end.index()
            || b != u8::from(condition != test.negate)
        {
            return Err(bad());
        }
    }
    Ok(())
}
