//! Reconstruct edges from lexical intervals independently of the planner.
//! Each non-empty interval is entered through its first block. Its last
//! statement must return or transfer to its prescribed continuation.
//! This makes the simple lexical scope test valid even with nested joins.

use super::super::{
    ir::*,
    plan::{Action, RegionPlan},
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
    check.range(0, size, size, 0)?;
    Ok(check.scopes)
}

struct Check<'a, 'code> {
    ir: &'a FunctionIr<'code>,
    plan: &'a RegionPlan,
    scopes: Scopes,
}

impl Check<'_, '_> {
    fn range(&mut self, mut block: usize, end: usize, exit: usize, depth: u8) -> Result<(), Issue> {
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
            if let Action::For { step, packed } = action {
                if step.index() <= block
                    || step.index() >= end
                    || (step.index() + 1 == end && exit != end)
                {
                    return Err(bad());
                }
                super::loops::check(self.ir, self.plan, last, step, packed)?;
                self.scopes.end[step.index()] = step.index() + 1;
                self.range(block + 1, step.index(), step.index(), depth + 1)?;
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
                self.range(block + 1, split, next, depth + 1)?;
                if after != split {
                    self.range(split, after, next, depth + 1)?;
                }
                block = after;
                continue;
            }
            let next = if block + 1 == end { exit } else { block + 1 };
            match (action, edges) {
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
